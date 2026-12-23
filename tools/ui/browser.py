"""Headless Chrome and a private oxid-qr2 server, with nothing but the Python
standard library.

Everything here is isolated from the person running it:

  * the server listens on a free port and keeps its settings and projects in
    an empty temporary folder, so a stored IBM Quantum key or a real project
    is never seen or used;
  * the browser uses a temporary profile;
  * every call to /api/ibm/ or /api/ionq/ is answered inside the page by
    `ibm_mock.js` and `ionq_mock.js`, so
    no job can reach a real device and no network is needed.
"""
import base64, json, os, shutil, socket, struct, subprocess, sys, tempfile, time, urllib.parse, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
HERE = os.path.dirname(os.path.abspath(__file__))

CHROME_CANDIDATES = [
    os.environ.get("CHROME", ""),
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    shutil.which("google-chrome") or "", shutil.which("chromium") or "", shutil.which("chromium-browser") or "",
]

# `?fresh` in the address: without what earlier tests changed in the lessons.
FRESH = ("try { if (location.search.includes('fresh')) for (const k of Object.keys(localStorage)) if (k.startsWith('oxid-qr2.lesson.')) localStorage.removeItem(k) } catch {}")
ERROR_HOOK = ("window.__errors = [];"
              "addEventListener('error', e => __errors.push(e.message + ' @' + e.lineno));"
              "addEventListener('unhandledrejection', e => __errors.push('rejected: ' + e.reason));")


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Socket:
    """One DevTools connection (a page, or the sandboxed panel iframe)."""

    def __init__(self, port, ws_url):
        path = ws_url.split(f":{port}", 1)[1]
        self.s = socket.create_connection(("127.0.0.1", port))
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall((f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            buf += self.s.recv(4096)
        self.buf = buf.split(b"\r\n\r\n", 1)[1]
        self.id = 0

    def _read(self, n):
        while len(self.buf) < n:
            chunk = self.s.recv(1 << 20)
            if not chunk:
                raise EOFError("the browser closed the connection")
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def _frame(self):
        data = b""
        while True:
            b0, b1 = self._read(2)
            n = b1 & 127
            if n == 126:
                n = struct.unpack(">H", self._read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self._read(8))[0]
            data += self._read(n)
            if b0 & 0x80:
                return data

    def call(self, method, **params):
        self.id += 1
        payload = json.dumps({"id": self.id, "method": method, "params": params}).encode()
        mask = os.urandom(4)
        if len(payload) < 126:
            head = bytes([0x81, 0x80 | len(payload)])
        elif len(payload) < 65536:
            head = bytes([0x81, 0x80 | 126]) + struct.pack(">H", len(payload))
        else:
            head = bytes([0x81, 0x80 | 127]) + struct.pack(">Q", len(payload))
        self.s.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
        while True:
            msg = json.loads(self._frame())
            if msg.get("id") == self.id:
                if "error" in msg:
                    raise RuntimeError(msg["error"])
                return msg["result"]

    def js(self, expr):
        r = self.call("Runtime.evaluate", expression=expr, awaitPromise=True, returnByValue=True)
        if "exceptionDetails" in r:
            d = r["exceptionDetails"]
            raise RuntimeError(d.get("exception", {}).get("description", d["text"]))
        return r["result"].get("value")

    def wait(self, expr, timeout=20, what=None):
        """Polls a JavaScript condition until it is truthy."""
        end = time.time() + timeout
        while time.time() < end:
            try:
                value = self.js(expr)
            except RuntimeError:
                value = None
            if value:
                return value
            time.sleep(0.1)
        raise TimeoutError(f"timed out waiting for {what or expr}")

    def close(self):
        self.s.close()


class Ide(Socket):
    """A private server plus a headless browser pointed at it."""

    def __init__(self, width=1600, height=1000, mock_ibm="connected"):
        binary = os.environ.get("OXID_QR2D", os.path.join(ROOT, "target", "release", "oxid-qr2d"))
        if not os.path.exists(binary):
            sys.exit(f"{binary} not found: run `cargo build --release` first.")
        chrome = next((c for c in CHROME_CANDIDATES if c and os.path.exists(c)), None)
        if not chrome:
            sys.exit("No Chrome, Chromium, Edge or Brave found. Set CHROME to the browser binary.")
        self.tmp = tempfile.mkdtemp(prefix="oxid-qr2-ui-")
        self.port = free_port()
        env = {**os.environ, "OXID_QR2_CONFIG_DIR": os.path.join(self.tmp, "config")}
        self.server = subprocess.Popen([binary, "--port", str(self.port)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.base = f"http://127.0.0.1:{self.port}"
        self._until(lambda: urllib.request.urlopen(self.base + "/api/system").status == 200, "the server")
        self.debug = free_port()
        self.chrome = subprocess.Popen([chrome, "--headless=new", f"--remote-debugging-port={self.debug}", f"--user-data-dir={os.path.join(self.tmp, 'profile')}",
                                        f"--window-size={width},{height}", "--hide-scrollbars", "--force-device-scale-factor=1", "--no-first-run", "about:blank"],
                                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        page = self._until(lambda: [t for t in self._targets() if t["type"] == "page"], "the browser")
        super().__init__(self.debug, page[0]["webSocketDebuggerUrl"])
        self.call("Page.enable")
        # A slow computer, such as the ones that run the tests on GitHub.
        if float(os.environ.get("SLOW", 1)) > 1:
            self.call("Emulation.setCPUThrottlingRate", rate=float(os.environ["SLOW"]))
        # The system's theme, as the page sees it. Dark unless a test asks otherwise.
        self.system_theme("dark")
        self.call("Page.addScriptToEvaluateOnNewDocument", source=FRESH + ERROR_HOOK)
        if mock_ibm:
            mock = open(os.path.join(HERE, "ibm_mock.js")).read().replace("__MODE__", mock_ibm)
            self.call("Page.addScriptToEvaluateOnNewDocument", source=mock)
            mock = open(os.path.join(HERE, "ionq_mock.js")).read().replace("__MODE__", mock_ibm)
            self.call("Page.addScriptToEvaluateOnNewDocument", source=mock)
        self.errors = []

    def _until(self, probe, what, timeout=20):
        end = time.time() + timeout
        while time.time() < end:
            try:
                value = probe()
                if value:
                    return value
            except Exception:
                pass
            time.sleep(0.1)
        self.stop()
        sys.exit(f"{what} did not start.")

    def _targets(self):
        return json.load(urllib.request.urlopen(f"http://127.0.0.1:{self.debug}/json"))

    def system_theme(self, scheme):
        """What `prefers-color-scheme` says: 'light' or 'dark'."""
        self.call("Emulation.setEmulatedMedia", features=[{"name": "prefers-color-scheme", "value": scheme}])

    def resize(self, width, height):
        self.call("Emulation.setDeviceMetricsOverride", width=width, height=height, deviceScaleFactor=1, mobile=False)

    def open(self, lesson, mode="learn"):
        """Loads a lesson from scratch and waits until it is compiled."""
        self.collect_errors()
        self.call("Page.navigate", url=f"{self.base}/?fresh={time.time()}#{lesson}")
        self.wait("document.readyState === 'complete' && !!window.qr2ide", what="the page")
        self.wait(f"window.qr2ide?.app.entry === '{lesson}' && !!window.qr2ide.app.compiled", what=f"lesson {lesson}")
        if self.js("document.body.dataset.mode") != mode:
            self.js(f"document.querySelector('[data-mode={mode}]').click()")

    def click(self, selector):
        self.js(f"document.querySelector({json.dumps(selector)}).click()")

    def text(self, selector):
        return self.js(f"(document.querySelector({json.dumps(selector)}) || {{}}).textContent || ''")

    def rect(self, selector):
        return self.js(f"(() => {{ const r = document.querySelector({json.dumps(selector)}).getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; }})()")

    def mouse(self, x, y):
        for kind in ("mousePressed", "mouseReleased"):
            self.call("Input.dispatchMouseEvent", type=kind, x=x, y=y, button="left", clickCount=1)

    def key(self, key, code=None, modifiers=0, vk=0):
        for kind in ("keyDown", "keyUp"):
            self.call("Input.dispatchKeyEvent", type=kind, key=key, code=code or key, modifiers=modifiers, windowsVirtualKeyCode=vk)

    def state(self):
        return self.js("document.getElementById('st-state').dataset.state")

    def panel(self):
        """A connection to the lesson's panel (a sandboxed iframe, its own process)."""
        frames = self._until(lambda: [t for t in self._targets() if t["type"] == "iframe"], "the lesson panel")
        return Socket(self.debug, frames[-1]["webSocketDebuggerUrl"])

    def new_tab(self, url):
        """A connection to another tab of the same browser."""
        r = urllib.request.Request(f"http://127.0.0.1:{self.debug}/json/new?{urllib.parse.quote(url, safe='')}", method="PUT")
        return Socket(self.debug, json.load(urllib.request.urlopen(r))["webSocketDebuggerUrl"])

    def collect_errors(self):
        try:
            self.errors.extend(self.js("(window.__errors || []).splice(0)") or [])
        except RuntimeError:
            pass
        return self.errors

    def shot(self, path, clip=None):
        args = {"format": "png"}
        if clip:
            args["clip"] = {"x": clip[0], "y": clip[1], "width": clip[2], "height": clip[3], "scale": 1}
        with open(path, "wb") as f:
            f.write(base64.b64decode(self.call("Page.captureScreenshot", **args)["data"]))

    def stop(self):
        for proc in (getattr(self, "chrome", None), getattr(self, "server", None)):
            if proc:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
        shutil.rmtree(self.tmp, ignore_errors=True)
