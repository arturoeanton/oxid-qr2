#!/usr/bin/env python3
"""End-to-end tests of the IDE in a headless browser.

    cargo build --release
    python3 tools/ui/test_ui.py            # every test
    python3 tools/ui/test_ui.py ibm help   # only the tests whose name contains a word
    SLOW=6 python3 tools/ui/test_ui.py     # with a browser six times slower

Needs Chrome, Chromium, Edge or Brave (set CHROME to choose). It starts its
own server on a free port and never touches a real IBM Quantum account: see
browser.py.
"""
import glob, json, os, sys, time, traceback, urllib.request, xml.etree.ElementTree
from browser import Ide, ROOT, Socket, Socket
from fake_model import FakeModel

TESTS = []
def test(fn):
    TESTS.append(fn)
    return fn

def check(condition, message):
    if not condition:
        raise AssertionError(message)

def set_source(ide, text):
    ide.js(f"(() => {{ const s = document.getElementById('src'); s.value = {json.dumps(text)}; s.dispatchEvent(new Event('input')); }})()")

def open_picker(ide):
    """Lessons, exercises and projects together: Ctrl O."""
    ide.js("document.dispatchEvent(new KeyboardEvent('keydown', {key: 'o', ctrlKey: true, bubbles: true}))")

def open_entry(ide, entry):
    """As a person does it: the picker, and the card."""
    open_picker(ide)
    ide.js(f"document.querySelector('.pick-card[data-entry=' + JSON.stringify({json.dumps(entry)}) + ']').click()")

def new_project(ide, name):
    """As a person does it: the menu's entry, the name, and Create."""
    ide.click("#btn-new")
    ide.js(f"{{ const i = document.getElementById('ask-input'); i.value = {json.dumps(name)}; i.dispatchEvent(new Event('input')) }}")
    ide.click("#ask-yes")

def entries(ide, section):
    open_picker(ide)
    found = ide.js(f"window.pickedSection = [...document.querySelectorAll('#pick-sections button')].find(b => b.dataset.section === '{section}').click(), [...document.querySelectorAll('.pick-card')].map(c => c.dataset.entry)")
    ide.click("#btn-pick-close")
    return found

def compile_now(ide):
    ide.js("document.getElementById('src').dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', ctrlKey: true, bubbles: true}))")


@test
def loads_and_lists_every_lesson(ide):
    ide.open("01_superposition_and_phase")
    ide.wait("document.getElementById('st-state').dataset.state === 'idle'", what="a connected session")
    lessons = entries(ide, "lesson")
    on_disk = sum(len(glob.glob(os.path.join(ROOT, "crates", "oxid-qr2d", "examples_qr2", ext))) for ext in ("*.qr2", "*.qasm"))
    check(len(lessons) == on_disk, f"{on_disk} lessons on disk, {len(lessons)} in the picker")
    check(ide.text("#compile-info").startswith("✓"), "the first lesson should compile: " + ide.text("#compile-info"))


@test
def every_lesson_compiles_and_shows_its_panel(ide):
    ide.open("01_superposition_and_phase")
    lessons = entries(ide, "lesson")
    for lesson in lessons:
        ide.open(lesson)
        info = ide.text("#compile-info")
        check(info.startswith("✓"), f"{lesson}: {info}")
        check(ide.text("#lesson-card").strip() != "", f"{lesson}: empty lesson card")
    check(not ide.collect_errors(), f"JavaScript errors while visiting lessons: {ide.errors}")


@test
def run_step_and_step_back(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.click("#btn-next")
    ide.wait("document.getElementById('st-state').dataset.state === 'paused'", what="the first breakpoint")
    stop = ide.wait("window.qr2ide.app.frame.pc", what="the frame of the breakpoint")
    ide.click("#btn-step")
    # Compare with the breakpoint: reading the position right after the click
    # may still give the old frame, and then the step back never shows.
    ide.wait(f"window.qr2ide.app.frame.pc > {stop}", what="a step forward")
    ide.click("#btn-back")
    ide.wait(f"window.qr2ide.app.frame.pc === {stop}", what="a step back")
    ide.click("#btn-run")
    ide.wait("document.getElementById('st-state').dataset.state === 'finished'", what="the end of the program")
    creg = ide.text("#creg-line")
    check("00" in creg or "11" in creg, f"a Bell pair measures 00 or 11, the page shows: {creg!r}")
    ide.click("#btn-reset")
    ide.wait("window.qr2ide.app.frame.pc === 0", what="reset")


@test
def compile_errors_point_at_the_line(ide):
    ide.open("01_superposition_and_phase")
    set_source(ide, "qreg q[2];\nh q[0];\ncnot q[0], q[0];\n")
    compile_now(ide)
    info = ide.wait("(t => t.startsWith('✗') && t)(document.getElementById('compile-info').textContent)", what="the error message")
    check("line 3" in info, f"the error should name line 3: {info}")
    set_source(ide, "qreg q[2];\nh q[0];\ncnot q[0], q[1];\n")
    compile_now(ide)
    ide.wait("document.getElementById('compile-info').textContent.startsWith('✓')", what="a clean compile after the fix")


@test
def help_palette_and_engine_drawer(ide):
    ide.open("01_superposition_and_phase")
    ide.click("#btn-help")
    check(not ide.js("document.getElementById('help').hidden"), "the Help dialog should open")
    for tab in ("language", "shortcuts", "about"):
        ide.click(f"[data-help={tab}]")
    ide.wait("/^\\d+\\.\\d+\\.\\d+/.test(document.getElementById('about-version').textContent.replace(/^v/, ''))", what="the version in About")
    ide.key("Escape", vk=27)
    ide.wait("document.getElementById('help').hidden", what="Escape closing Help")
    ide.key("k", "KeyK", modifiers=2, vk=75)
    ide.wait("!document.getElementById('palette').hidden", what="the command palette")
    ide.js("(() => { const i = document.getElementById('palette-input'); i.value = 'grover'; i.dispatchEvent(new Event('input')); })()")
    check(ide.js("document.querySelectorAll('#palette-list > *').length") >= 1, "the palette should find the Grover lessons")
    ide.key("Escape", vk=27)
    ide.wait("document.getElementById('palette').hidden", what="Escape closing the palette")
    ide.click("#btn-engine")
    ide.wait("document.getElementById('btn-engine').getAttribute('aria-expanded') === 'true'", what="the engine drawer")
    ide.key("Escape", vk=27)
    ide.wait("document.getElementById('btn-engine').getAttribute('aria-expanded') === 'false'", what="Escape closing the drawer")


@test
def lesson_panel_runs_many_shots(ide):
    ide.open("15_phase_estimation")
    panel = ide.panel()
    panel.wait("!!document.querySelector('#go')", what="the panel's button")
    panel.js("document.querySelector('#go').click()")
    note = panel.wait("(t => t.includes('5/16') && t)(document.getElementById('note').textContent)", timeout=30, what="the phase estimate")
    panel.close()
    check("0.3125" in note, f"phase estimation of 5/16 should read 0.3125: {note}")


@test
def edits_made_while_compiling_are_not_lost(ide):
    ide.open("01_superposition_and_phase")
    # Both happen before the first answer can arrive.
    ide.js("""(() => {
      const s = document.getElementById('src'), type = (t) => { s.value = t; s.dispatchEvent(new Event('input')); };
      type('qreg q[1];\\ncreg c[2];\\nmeasure q[0] -> c[0];\\n');
      document.getElementById('btn-run').click();
      type('qreg q[1];\\ncreg c[2];\\nx q[0];\\nmeasure q[0] -> c[1];\\n');
    })()""")
    ide.wait("window.qr2ide.app.dirty === false || window.qr2ide.app.runs.total > 0", what="the first answer")
    ide.click("#btn-run")
    ide.wait("[...window.qr2ide.app.runs.seen.values()].some(r => r.cregs.c === 2)", what="a run of the text on the screen")


@test
def a_form_always_gets_an_answer(ide):
    ide.open("01_superposition_and_phase")
    form = "<p id=out></p><script>const say = (p) => p.then(v => v.shots ?? v.type, e => 'no: ' + e.message);</script>"
    program = lambda gate: f'param n = 1;\nqreg q[1];\ncreg c[1];\n{gate} q[0];\nmeasure q -> c;\nui f = html """{form}""";\n'
    set_source(ide, program("x"))
    compile_now(ide)
    ide.wait("window.qr2ide.app.panels.length === 1 && window.qr2ide.app.compiled?.ui.length === 1", what="the form")
    panel = ide.panel()
    panel.wait("typeof say === 'function'", what="the script of the form")
    # Several requests while the new parameter compiles: each one is answered.
    panel.js("qr2.setParams({n: 2}); Promise.all([say(qr2.shots(10)), say(qr2.shots(20)), say(qr2.shots(0)), say(qr2.run())]).then(r => { out.textContent = r.join('|'); })")
    answers = panel.wait("document.getElementById('out').textContent", what="the four answers")
    check(answers.startswith("10|20|no: ") and answers.endswith("|finished"), f"answers: {answers}")
    # A program that does not compile answers too.
    panel.js("qr2.setParams({other: 2}); Promise.all([say(qr2.shots(10)), say(qr2.run())]).then(r => { out.textContent = r.join('|'); })")
    answers = panel.wait("(t => t.includes('other') && t)(document.getElementById('out').textContent)", what="the two errors")
    panel.close()
    check(answers.count("no: ") == 2, f"answers: {answers}")


@test
def rsa_panel_factors_and_explains_what_it_cannot(ide):
    ide.open("09_rsa_cracker")
    panel = ide.panel()
    panel.wait("typeof shor === 'function'", what="the script of the form")
    for n, expected in [(81, "3 to the power of 4"), (21, "N = 3 × 7|N = 7 × 3")]:
        panel.js(f"document.getElementById('own-n').value = {n}; document.getElementById('factor').click()")
        panel.wait(f"/{expected}/.test(document.getElementById('steps').textContent) && !busy", timeout=60, what=f"the answer for {n}")
    panel.close()


@test
def theme_follows_the_system_until_the_user_picks_one(ide):
    background = "getComputedStyle(document.body).backgroundColor"
    margin = "Array.from(document.getElementById('cv-circ').getContext('2d').getImageData(4, 4, 1, 1).data.slice(0, 3)).join()"
    theme = "document.documentElement.dataset.theme || 'system'"
    ide.open("09_rsa_cracker")
    check(ide.js(theme) == "system" and ide.js(background) == "rgb(8, 11, 16)", ide.js(background))
    dark_margin = ide.js(margin)
    # The system turns light: the page and the canvases follow it.
    ide.system_theme("light")
    ide.wait(f"{background} === 'rgb(243, 245, 248)'", what="the light page")
    ide.wait(f"{margin} === '255,255,255'", what="the circuit drawn in light colours")
    # The user picks dark: it stays dark, also for the form, and after reloading.
    ide.click("#btn-theme")
    check(ide.js(theme) == "light", "the first click picks light")
    ide.click("#btn-theme")
    ide.wait(f"{background} === 'rgb(8, 11, 16)' && {margin} === {json.dumps(dark_margin)}", what="the dark page")
    check("Click to follow the system" in ide.js("document.getElementById('btn-theme').title"), ide.js("document.getElementById('btn-theme').title"))
    panel = ide.panel()
    panel.wait("document.documentElement.style.colorScheme === 'dark'", what="the form in the dark theme")
    check(panel.js("getComputedStyle(document.body).backgroundColor") == "rgb(14, 19, 27)", "the form should be dark")
    panel.close()
    ide.wait(f"{STORED}.then(d => d.settings.theme === 'dark')", what="the theme on the server")
    page = ide.js("fetch('/').then(r => r.text()).then(t => t.slice(0, 80))")
    check('<html lang="en" data-theme="dark">' in page, f"the page should arrive dark: {page}")
    ide.open("09_rsa_cracker")
    check(ide.js(theme) == "dark", "the choice should survive a reload")
    # Back to the system.
    ide.click("#btn-theme")
    ide.wait(f"{background} === 'rgb(243, 245, 248)'", what="the system theme again")
    panel = ide.panel()
    panel.wait("getComputedStyle(document.body).backgroundColor === 'rgb(255, 255, 255)'", what="the form in the light theme")
    panel.close()
    ide.system_theme("dark")
    ide.wait(f"{background} === 'rgb(8, 11, 16)'", what="the dark system again")


@test
def many_runs_are_counted_and_can_be_stopped(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.wait("window.qr2ide.app.compiled", what="the lesson to compile")
    ide.js("document.getElementById('btn-many').click()")
    ide.wait("window.qr2ide.app.runs.total === 1000", what="the thousand runs")
    check(ide.js("document.body.dataset.mode") == "lab" and ide.js("!document.getElementById('shots-tools').hidden"), "the histogram should be on the screen")
    csv = ide.js("import('/js/runs.js').then(m => m.runsAsCsv())").strip().split("\n")
    check(csv[0] == "c,count,fraction" and len(csv) == 3, f"a Bell pair has two outcomes: {csv}")
    check({row.split(",")[0] for row in csv[1:]} == {"0", "3"}, f"both bits are equal: {csv}")
    # A second batch adds to the first; any change of the program starts again.
    ide.js("document.getElementById('btn-many').click()")
    ide.wait("window.qr2ide.app.runs.total === 2000", what="the second batch")
    # Slow on purpose: 16 qubits, a million runs, and hardly two with the same outcomes.
    set_source(ide, "qreg q[16]; creg c[1]; h q; for k in 0..60 { measure q[k % 16] -> c[0]; h q[k % 16]; } measure q[1] -> c[0];")
    ide.js("(s => { s.value = '1000000'; s.dispatchEvent(new Event('change')); })(document.getElementById('many-count')); document.getElementById('btn-many').click()")
    ide.wait("document.getElementById('st-state').textContent.includes('1,000,000')", what="the sign that it is busy")
    check(ide.js("document.getElementById('btn-stop').classList.contains('on')"), "Stop should show that there is something to stop")
    ide.click("#btn-stop")
    ide.wait("document.getElementById('btn-many').textContent === '×1M' && document.getElementById('st-state').dataset.state !== 'running'", what="the runs to stop")
    check(ide.js("window.qr2ide.app.runs.total") == 0, "stopped runs are not counted")
    set_source(ide, "qreg q[1]; h q;")
    ide.js("document.getElementById('btn-many').click()")
    ide.wait("document.getElementById('log').lastElementChild.textContent.includes('does not measure')", what="the advice to measure")


@test
def stop_ends_a_program_and_what_a_form_was_doing(ide):
    # A program that never ends.
    ide.open("01_superposition_and_phase")
    set_source(ide, "qreg q[1]; int n = 0;\nwhile (n < 1) { h q[0]; n = 0; }")
    ide.click("#btn-run")
    ide.wait("document.getElementById('btn-stop').classList.contains('on')", what="the run")
    ide.click("#btn-stop")
    ide.wait("window.qr2ide.app.frame.pc === 0 && document.getElementById('st-state').dataset.state === 'idle'", timeout=3, what="the program back at the start")
    check(not ide.js("document.getElementById('btn-stop').classList.contains('on')"), "nothing is left to stop")
    # The attack on the vault: many long runs, asked for by the form.
    ide.open("11_rsa_vault")
    panel = ide.panel()
    panel.wait("!!document.getElementById('lock')?.onclick", what="the form")
    panel.js("(async () => { const b = document.getElementById('bits'); b.value = '26'; b.dispatchEvent(new Event('change')); document.getElementById('lock').click(); })()")
    panel.wait("!document.getElementById('crack').disabled", what="the new key")
    panel.js("document.getElementById('crack').click()")
    ide.wait("document.getElementById('st-state').dataset.state === 'running'", timeout=60, what="the attack")
    ide.click("#btn-stop")
    panel.wait("!document.getElementById('crack').disabled && !document.getElementById('lock').disabled", timeout=5, what="the form ready again")
    check("stopped" in panel.js("document.getElementById('trace').textContent"), "the form should say that it was stopped")
    # The operation in progress has to end first: with this many qubits, on a
    # busy computer, that alone can take a while.
    ide.wait("document.getElementById('st-state').dataset.state === 'idle'", what="the simulator to stop")
    time.sleep(1)
    state = ide.js("JSON.stringify([document.getElementById('st-state').dataset.state, window.qr2ide.app.frame?.state, window.qr2ide.app.frame?.pc, window.qr2ide.app.pending.length, document.getElementById('log').lastElementChild?.textContent])")
    check(state.startswith('["idle"'), f"the form must not start another run: {state}")


@test
def vault_estimates_keys_too_large_to_simulate(ide):
    ide.open("11_rsa_vault")
    panel = ide.panel()
    panel.wait("document.querySelectorAll('#cost tr').length === 6", what="the cost of the default key")
    pick = lambda bits: panel.js(f"(b => {{ b.value = '{bits}'; b.dispatchEvent(new Event('change')); }})(document.getElementById('bits'))")
    cost = lambda: panel.js("document.getElementById('cost').innerText")
    pick(2048)
    text = cost()
    check("2,049" in text and "bytes" in text and "10^" in text, f"the simulator: {text}")
    check("hours" in text and "20,000,000" in text, f"8 hours and 20 million qubits, as published: {text}")
    check(panel.js("!document.getElementById('lock').disabled && !document.getElementById('crack').disabled"), "a key can be made, and the attempt can start")
    # The attempt: the clocks run, and real keys are broken until the machine
    # cannot hold the next size.
    panel.js("document.getElementById('crack').click()")
    panel.wait("document.getElementById('q-num').textContent.includes(' of ')", what="the clocks")
    first = panel.js("document.getElementById('q-num').textContent")
    panel.wait("document.getElementById('trace').textContent.includes('broken in')", timeout=40, what="the first key broken")
    check(panel.js("document.getElementById('q-num').textContent") != first, "the clocks should move")
    check("10^" in panel.js("document.getElementById('s-num').textContent"), panel.js("document.getElementById('s-num').textContent"))
    check("years from now" in panel.js("document.getElementById('race-note').textContent"), panel.js("document.getElementById('race-note').textContent"))
    trace = panel.js("document.getElementById('trace').innerText")
    check("largest key that can be broken here is RSA-" in trace and "Attacking a real RSA-16 key" in trace, trace[:400])
    # Only a real run on real qubits writes these lines.
    check("measurement 1:" in trace and "qubits ·" in trace, trace[:400])
    check(ide.js("window.qr2ide.app.compiled.qubits.length") >= 17, "the circuit should hold the key's qubits")
    check("which you broke on this computer" in panel.js("document.getElementById('cost-note').innerText"), "the estimate should now use this computer")
    panel.js("document.getElementById('crack').click()")
    panel.wait("document.getElementById('crack').textContent.includes('Try to break it')", what="the attempt to stop")
    ide.wait("document.getElementById('st-state').dataset.state !== 'running'", what="the simulator to stop")
    # Any size in between, and the attempt follows it.
    panel.js("document.getElementById('crack').click()")
    panel.js("(r => { r.value = '777'; r.dispatchEvent(new Event('input')); })(document.getElementById('any'))")
    check(panel.js("document.getElementById('bits').value") == "777" and "778" in cost(), cost())
    check("RSA-777" in panel.js("document.getElementById('any-bits').textContent"), "the size should be shown")
    check("Stop the attempt" in panel.js("document.getElementById('crack').textContent"), "it should keep working")
    panel.js("(r => { r.value = '1024'; r.dispatchEvent(new Event('input')); })(document.getElementById('any'))")
    check(panel.js("document.querySelectorAll('#own-size').length") == 0 and panel.js("document.getElementById('bits').value") == "1024", "a shortcut needs no extra option")
    panel.js("document.getElementById('crack').click()")
    panel.wait("document.getElementById('crack').textContent.includes('Try to break it')", what="the attempt to stop")
    ide.wait("document.getElementById('st-state').dataset.state !== 'running'", what="the simulator to stop")
    # A real key of a size the simulator cannot break.
    pick(512)
    panel.js("document.getElementById('lock').click()")
    panel.wait("document.getElementById('key').textContent.includes('digits')", timeout=30, what="a 512-bit key")
    digits = panel.js("document.querySelector('#key b').textContent")
    n = int(digits)
    check(n.bit_length() == 512 and all(n % p for p in (2, 3, 5, 7, 11, 13)), f"N should have 512 bits and no small factors: {n}")
    blocks = panel.js("document.querySelector('#ciphertext b').textContent").split()
    check(len(blocks) == 1 and 0 < int(blocks[0], 16) < n, f"the secret fits in one block below N: {blocks}")
    message = int.from_bytes("THE GOLD IS IN THE BASEMENT".encode(), "big")
    check(pow(message, 65537, n) == int(blocks[0], 16), "the block should be the secret to the power e, mod N")
    # Back to a size that runs: the vault works as before.
    pick(16)
    check(panel.js("document.getElementById('crack').disabled && !document.getElementById('lock').disabled"), "lock first, then break")
    check(ide.js("window.qr2ide.app.formErrors.length") == 0, str(ide.js("window.qr2ide.app.formErrors")))
    panel.close()


def vault_frames(ide):
    """Every open copy of the vault's form: the panel's, and the remote dialog's when it is open."""
    out = []
    for t in ide._targets():
        if t["type"] != "iframe":
            continue
        s = Socket(ide.debug, t["webSocketDebuggerUrl"])
        if s.js("!!document.getElementById('in-n')"):
            out.append(s)
        else:
            s.close()
    return out


@test
def vault_breaks_a_key_made_elsewhere(ide):
    ide.open("11_rsa_vault")
    panel = ide.panel()
    panel.wait("typeof checkKey === 'function' && !!document.getElementById('use').onclick", what="the form")
    js = lambda expr: panel.js(expr)
    # What the websites show, read as they show it. Values made up for the test.
    check(js("JSON.stringify(parsePasted('Public key: (n, e) = (2726083, 65537)'))") == '{"n":"2726083","e":"65537"}', "CrypTool's (n, e) = (…)")
    check(js("JSON.stringify(parsePasted('(e,n) = (16105, 50621) ciphertext: 35582,48321'))") == '{"e":"16105","n":"50621","c":"35582, 48321"}', "CrypTool didactic, e first")
    check(js("JSON.stringify(parsePasted('C=2411070\\nE=65537\\nN=2726083'))") == '{"c":"2411070","e":"65537","n":"2726083"}', "dCode's labels")
    check(js("parseBlocks('[0x24ca3e, 2411070;\\n7]').join()") == "2411070,2411070,7", "blocks in hexadecimal and decimal, any separator")
    # A hand-made key in each format: the private key and the message come back.
    def opens(p, q, e, n, blocks, conv, opts="{}"):
        return js(f"(() => {{ const k = openWith({p}, {q}, {e}n, {n}n, parseBlocks({json.dumps(blocks)})); const r = decodeMessage(k.messages, '{conv}', {{n: {n}n, ...{opts}}}); return [String(k.d), String(k.phi), k.messages.join(), r.text, r.how]; }})()")
    # CrypTool "RSA step by step": one number.
    d, phi, m, text, how = opens(1361, 2003, 65537, 2726083, "1050319", "number")
    check((d, phi, m) == ("2717153", "2722720", "1234567"), f"d and φ as CrypTool and dCode show them: {d} {phi} {m}")
    check(opens(1361, 2003, 65537, 2726083, "1050319", "guess")[3] is None, "a number that is no text stays a number")
    # One character per block (CrypTool's ASCII, and this IDE's own encryption), in hexadecimal too.
    check(opens(61, 53, 17, 3233, "3000, 1486", "char")[3] == "HI", "one character per block")
    check(opens(53, 61, 17, 3233, "0xbb8 0x5ce", "guess")[3] == "HI", "guessed, from hexadecimal")
    # dCode: the bytes of the text as one number.
    text, how = opens(1361, 2003, 65537, 2726083, "0x24ca3e", "guess")[3:]
    check(text == "Hi" and "dCode" in how, f"dCode's bytes: {text} {how}")
    # CrypTool "RSA didactic": positions in A–Z a–z, two per block, 52-adic.
    check(opens(227, 223, 16105, 50621, "35582,48321", "alphabet", "{length: 2}")[3] == "HOLA", "CrypTool didactic, as chosen")
    text, how = opens(227, 223, 16105, 50621, "35582,48321", "guess")[3:]
    check(text == "HOLA" and "2 per block" in how, f"CrypTool didactic, guessed: {text} {how}")
    check(opens(227, 223, 16105, 50621, "35582,48321", "char")[3] != "HOLA", "the wrong convention does not pretend")
    # What is not a key to break, with its reason.
    def refused(n, e, c):
        return js(f"(() => {{ try {{ checkKey(parseWhole({json.dumps(n)}, 'N'), parseWhole({json.dumps(e)}, 'e'), parseBlocks({json.dumps(c)})); return 'accepted'; }} catch (x) {{ return x.message; }} }})()")
    for args, words in [
        (("3234", "17", "5"), "is even"),
        (("3229", "17", "5"), "is prime"),
        (("3249", "17", "5"), "57²"),          # 57² = 3249, and 57 = 3 × 19 is not prime
        (("6859", "17", "5"), "power of a prime"),   # 19³
        (("3233", "17", "3233"), "not smaller than N"),
        (("3233", "17", "5, 9999"), "Block 2"),
        (("3233", "1", "5"), "greater than 1"),
        (("3233", "17", "5 abc"), "is not a whole number"),
        (("32x33", "17", "5"), "N: “32x33” is not a whole number"),
        (("", "17", "5"), "N is missing"),
        (("3233", "17", ""), "ciphertext is missing"),
    ]:
        got = refused(*args)
        check(words in got, f"{args}: {got}")
    check(refused("3233", "17", "5") == "accepted", "a good key")
    check(js("(() => { try { openWith(3, 1105, 17n, 3315n, [2n]); } catch (x) { return x.message; } })()").endswith("not an RSA key of two primes."), "three primes")
    check("share the factor" in js("(() => { try { openWith(61, 53, 3n, 3233n, [2n]); } catch (x) { return x.message; } })()"), "e without an inverse")
    # From end to end: import mode, the three pasted at once, Shor in the simulator, and the message.
    js("(r => { r.checked = true; r.dispatchEvent(new Event('change')); })(document.querySelector('input[name=mode][value=import]'))")
    check(js("!document.getElementById('import').hidden && document.getElementById('make').hidden"), "the import fields replace the others")
    check(js("document.getElementById('crack').disabled"), "nothing to break yet")
    js("document.getElementById('in-all').value = 'Public key: (n, e) = (3233, 17)\\nc = 3000, 1486'; document.getElementById('fill').click()")
    check(js("document.getElementById('in-n').value") == "3233" and js("document.getElementById('in-c').value") == "3000, 1486", "the fields filled from the pasted text")
    check("12-bit RSA modulus" in js("document.getElementById('check').textContent"), js("document.getElementById('check').textContent"))
    check("13" in js("document.getElementById('cost').innerText"), "the cost is the imported key's")
    js("document.getElementById('crack').click()")
    panel.wait("!document.getElementById('opened').hidden", timeout=60, what="the key broken")
    check("53 × 61" in js("document.getElementById('factors').textContent"), js("document.getElementById('factors').textContent"))
    summary = js("document.getElementById('summary').textContent")
    check("φ(N) = (p − 1)(q − 1) = 3120" in summary and "d = e⁻¹ mod φ(N) = 2753" in summary, summary)
    panel.wait("document.getElementById('plaintext').textContent === 'HI'", what="the message")
    check("72, 73" in js("document.getElementById('numbers').textContent"), js("document.getElementById('numbers').textContent"))
    # Read another way: the numbers as they are.
    js("(s => { s.value = 'number'; s.dispatchEvent(new Event('change')); })(document.getElementById('conv'))")
    panel.wait("document.getElementById('plaintext').textContent === '72 73'", what="the numbers")
    # A key larger than this computer can simulate: said, and estimated.
    big = 1427247692705959880439315947500961989719490561   # (2⁶¹ − 1)(2⁸⁹ − 1): two primes, 150 bits
    js(f"document.getElementById('in-n').value = '{hex(big)}'; document.getElementById('in-c').value = '5'; document.getElementById('use').click()")
    text = js("document.getElementById('check').textContent")
    check("150 bits: the largest this computer can break by simulating is RSA-" in text, text)
    check("Try to break it" in js("document.getElementById('crack').textContent") and not js("document.getElementById('crack').disabled"), "the attempt, as for a large key made here")
    check("151" in js("document.getElementById('cost').innerText"), "the cost of 150 bits")
    js("document.getElementById('in-n').value = 'zz'; document.getElementById('use').click()")
    check(js("document.getElementById('check').className") == "bad" and js("document.getElementById('crack').disabled"), "a bad key cannot be attacked")
    panel.close()
    # The remote dialog's copy of the form: the imported values are the ones sent.
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-form iframe')", what="the form inside the dialog")
    time.sleep(0.5)
    frames = [f for f in vault_frames(ide) if not f.js("document.getElementById('in-n').value")]
    check(frames, "the dialog's copy of the form")
    dialog = frames[0]
    dialog.wait("typeof useImported === 'function'", what="the dialog's form")
    dialog.js("(r => { r.checked = true; r.dispatchEvent(new Event('change')); })(document.querySelector('input[name=mode][value=import]'))")
    dialog.js("document.getElementById('in-n').value = '3233'; document.getElementById('in-e').value = '17'; document.getElementById('in-c').value = '3000 1486'; document.getElementById('use').click(); document.getElementById('crack').click()")
    ide.wait("document.querySelector('#ibm-form .rf-state').textContent.includes('N = 3233')", timeout=30, what="the imported N, as it will be sent")
    dialog.close()
    ide.click("#ibm-close")


@test
def the_editor_helps_while_typing(ide):
    ide.open("01_superposition_and_phase")
    ide.wait("window.qr2ide.app.compiled", what="the lesson to compile")
    set_source(ide, "")
    ide.js("document.getElementById('src').focus()")
    source = lambda: ide.js("document.getElementById('src').value")
    write = lambda text: ide.js(f"document.execCommand('insertText', false, {json.dumps(text)})")
    write("qreg q[2];")
    ide.key("Enter", vk=13)
    write("for i in 0..2 {")
    ide.key("Enter", vk=13)
    write("h q[i];")
    ide.key("Enter", vk=13)
    ide.js("document.getElementById('src').dispatchEvent(new KeyboardEvent('keydown', {key: '}', bubbles: true, cancelable: true}))")
    check(source() == "qreg q[2];\nfor i in 0..2 {\n  h q[i];\n}", f"indentation: {source()!r}")
    slash = "document.getElementById('src').dispatchEvent(new KeyboardEvent('keydown', {key: '/', ctrlKey: true, bubbles: true, cancelable: true}))"
    ide.js("document.getElementById('src').setSelectionRange(11, 999)"); ide.js(slash)
    check(source() == "qreg q[2];\n// for i in 0..2 {\n//   h q[i];\n// }", f"commented: {source()!r}")
    ide.js(slash)
    ide.key("Tab", vk=9)
    check(source() == "qreg q[2];\n  for i in 0..2 {\n    h q[i];\n  }", f"indented: {source()!r}")
    ide.key("Tab", vk=9, modifiers=8)
    check(source() == "qreg q[2];\nfor i in 0..2 {\n  h q[i];\n}", f"back: {source()!r}")
    ide.key("F10", vk=121)
    ide.wait("window.qr2ide.app.frame.pc > 0", what="F10 to execute a statement")
    ide.key("F10", vk=121, modifiers=8)
    ide.wait("window.qr2ide.app.frame.pc === 0", what="Shift F10 to undo it")
    # The way to the error.
    set_source(ide, "qreg q[2];\nh q[0];\nx  r[1];")
    compile_now(ide)
    ide.wait("!document.getElementById('btn-error').hidden", what="the button of the error")
    ide.js("document.activeElement.blur(); document.getElementById('btn-error').click()")
    caret = ide.js("document.activeElement.id + ' ' + document.getElementById('src').selectionStart")
    check(caret == "src 22", f"the cursor should be on `r`: {caret}")


@test
def a_dropped_file_opens(ide):
    ide.open("01_superposition_and_phase")
    drop = """(() => { const t = new DataTransfer(); t.items.add(new File([%s], %s)); window.dispatchEvent(new DragEvent('drop', {dataTransfer: t, cancelable: true})); })()"""
    ide.js(drop % ("'OPENQASM 3.0; qubit[3] q; h q;'", "'mine.qasm'"))
    ide.wait("window.qr2ide.app.docs[0].name === 'mine.qasm' && window.qr2ide.app.compiled?.qubits.length === 3", what="the dropped program")
    ide.js(drop % ("'x'", "'photo.png'"))
    ide.wait("document.getElementById('log').textContent.includes('photo.png')", what="the refusal of an image")
    check(ide.js("window.qr2ide.app.docs[0].name") == "mine.qasm", "the image should not replace the program")


@test
def nothing_is_out_of_reach_on_a_phone(ide):
    try:
        ide.resize(390, 800)
        ide.open("06_mps_60_qubits")
        out = ide.js("""[...document.querySelectorAll('.statusbar button, .statusbar select, #st-state, .topbar button')]
            .filter(e => e.getClientRects().length && !e.closest('.menu-list'))
            .filter(e => { const r = e.getBoundingClientRect(); return r.bottom > innerHeight || r.right > innerWidth || r.left < 0 }).map(e => e.id || e.textContent)""")
        check(out == [], f"controls outside the screen: {out}")
        cut = ide.js("[...document.querySelectorAll('.panel-title')].filter(e => e.scrollWidth > e.clientWidth + 1 || e.getBoundingClientRect().right > innerWidth).map(e => e.textContent)")
        check(cut == [], f"titles that are cut: {cut}")
        # What is asked for is brought into view.
        ide.open("02_bell_and_spooky_collapse")
        ide.click("#btn-many")
        ide.wait("window.qr2ide.app.runs.total >= 1000", what="the runs")
        ide.wait("(() => { const r = document.getElementById('cv-spec').getBoundingClientRect(); return r.height > 0 && r.top >= 0 && r.top < innerHeight - 100 })()", what="the histogram on the screen")
        out = ide.js("[...document.querySelectorAll('.topbar button, .statusbar button, [data-panel=output] .panel-tools :is(button, select)')].filter(e => e.getClientRects().length && !e.closest('.menu-list')).filter(e => { const r = e.getBoundingClientRect(), x = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2); return !x || !(e.contains(x) || x.contains(e)) }).map(e => e.id || e.textContent)")
        check(out == [], f"controls that cannot be reached after scrolling: {out}")
    finally:
        ide.resize(1600, 1000)


@test
def a_lesson_opens_at_its_first_words(ide):
    ide.open("02_bell_and_spooky_collapse")
    top = ide.js("(() => { const e = document.getElementById('editor').getBoundingClientRect(); return [...window.qr2ide.app.lineEls].findIndex(l => l.getBoundingClientRect().bottom > e.top + 8) })()")
    first = ide.js("document.getElementById('src').value.split('\\n').findIndex(l => !l.startsWith('//!'))")
    check(first > 0 and top == first, f"line {top + 1} is at the top, and the first one for the reader is {first + 1}")


@test
def the_run_button_of_the_devices_is_always_in_view(ide):
    try:
        for size in ((1280, 720), (390, 800)):
            ide.resize(*size)
            ide.open("03_quantum_teleportation")
            for provider in ("ionq", "ibm"):
                ide.js(f"window.__ionq.connected = true; window.openRemote('{provider}', 'run')")
                ide.wait(f"!document.getElementById('{provider}-send').disabled", what="the Run button")
                for button in ("send", "local"):
                    seen = ide.js(f"(() => {{ const r = document.getElementById('{provider}-{button}').getBoundingClientRect(); return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.id }})()")
                    check(seen == f"{provider}-{button}", f"{provider}-{button} is not in view at {size}: {seen}")
            ide.click("#ibm-close")
    finally:
        ide.resize(1600, 1000)


@test
def results_are_read_as_bits(ide):
    ide.open("08_hello_form")
    check(ide.js("!!document.querySelector('#say code') && !document.getElementById('say').textContent.includes('`')"), "code in a message should look like code")
    ide.open("02_bell_and_spooky_collapse")
    set_source(ide, "qreg q[2];\ncreg c[2];\nx q;\nmeasure q -> c;\n")
    ide.wait("document.getElementById('circ-info').textContent.startsWith('4 operations')", what="the program")
    ide.click("#btn-run")
    ide.wait("document.getElementById('say').textContent.includes('c = 3 (11)')", what="the result with its bits")
    set_source(ide, "qreg q[1];\nh q[0];\n")
    ide.wait("document.getElementById('circ-info').textContent === '1 operation \u00b7 1 column'", what="one operation, in singular")


@test
def an_error_is_seen_and_fixed(ide):
    ide.open("02_bell_and_spooky_collapse")
    value = "document.getElementById('src').value"
    broken = "document.getElementById('st-state').dataset.state === 'error'"
    set_source(ide, "qreg pair[2];\ncreg c[2];\nh pair[0];\ncnot pair[0], pair[1];\nmeasure pair -> c;\n")
    ide.wait("window.qr2ide.app.compiled?.qubits[0] === 'pair[0]'", what="the program")
    write(ide, "qreg pair[2];\ncreg c[2];\nh pair[0];\n  cnto pair[0], pair[1];\nmeasure pair -> c;\n")
    ide.wait(broken, what="the state of the program")
    check("line 4" in ide.text("#st-state"), ide.text("#st-state"))
    check(ide.js("window.qr2ide.app.names[0]") == "pair[0]", "what is still drawn keeps its names")
    # Run shows where the error is, instead of doing nothing.
    ide.js("document.activeElement.blur()")
    ide.click("#btn-run")
    ide.wait("document.activeElement.id === 'src'", what="the caret at the error")
    check(ide.text("#btn-fix") == "Change to cnot", ide.text("#btn-fix"))
    ide.click("#btn-fix")
    ide.wait(f"!({broken}) && !!window.qr2ide.app.compiled", what="the program to compile again")
    check("  cnot pair[0], pair[1];" in ide.js(value) and ide.js("document.getElementById('btn-fix').hidden"), ide.js(value))
    # Too many qubits for this simulator: the one that takes them, with a click.
    write(ide, "qreg q[40];\nh q;\n")
    ide.wait("document.getElementById('btn-fix').textContent === 'Use MPS' && !document.getElementById('btn-fix').hidden", what="the offer of another simulator")
    ide.click("#btn-fix")
    ide.wait("window.qr2ide.app.compiled?.qubits.length === 40", what="the program in MPS")


@test
def the_menu_from_the_keyboard(ide):
    ide.open("01_superposition_and_phase")
    at = lambda: ide.js("document.activeElement.id")
    ide.click("#menu-project .menu-btn")
    check(at() == "btn-choose", at())
    ide.key("ArrowDown", vk=40)
    check(at() == "btn-exercises", at())
    # Hidden entries are skipped, and what deletes everything is the last thing.
    ide.key("End", vk=35)
    check(at() == "btn-delete-all", at())
    ide.key("ArrowDown", vk=40)
    check(at() == "btn-choose", at())
    ide.key("Escape", vk=27)
    check(ide.js("document.activeElement.className") == "menu-btn" and ide.js("document.querySelector('#menu-project .menu-list').hidden"), "Escape closes the menu and goes back to its button")
    # The keys go by the name this computer gives them.
    key = "\u2318 K" if ide.js("navigator.platform").startswith("Mac") else "Ctrl K"
    check(ide.text("#btn-palette kbd") == key, ide.text("#btn-palette kbd"))


@test
def questions_are_asked_in_the_page(ide):
    ide.open("01_superposition_and_phase")
    only_projects(ide)
    ide.open("01_superposition_and_phase")
    ide.js("window.prompt = window.confirm = () => { throw new Error('the browser was asked') }; document.querySelector('#menu-project .menu-btn').click(); document.getElementById('btn-new').focus(); document.getElementById('btn-new').click()")
    check(ide.js("document.activeElement.id") == "ask-input", "the keyboard should be in the name")
    typed = lambda name: ide.js(f"(() => {{ const i = document.getElementById('ask-input'); i.value = {json.dumps(name)}; i.dispatchEvent(new Event('input')); return [document.getElementById('ask-error').textContent, document.getElementById('ask-yes').disabled]; }})()")
    why, off = typed("2 words")
    check("starting with a letter" in why and off, f"a name that is not valid: {why}")
    check(typed("fine") == ["", False], "a valid name")
    ide.key("Escape", vk=27)
    check(ide.js("document.getElementById('ask').hidden && window.qr2ide.app.project === null"), "Escape cancels")
    check(ide.js("document.activeElement.className") == "menu-btn", "the keyboard should be back in the menu")
    new_project(ide, "fine")
    ide.wait("window.qr2ide.app.project === 'fine'", what="the new project")
    ide.click("#btn-new")
    check("already exists" in typed("fine")[0], "a name that is taken")
    ide.click("#ask-no")
    only_projects(ide)


@test
def two_tabs_show_the_same_project(ide):
    ide.open("01_superposition_and_phase")
    new_project(ide, "shared")
    ide.wait("window.qr2ide.app.project === 'shared' && window.qr2ide.app.compiled", what="the new project")
    # The other tab, as this one sees it.
    ide.js("window.other = new BroadcastChannel('oxid-qr2'); window.heard = []; other.onmessage = (e) => heard.push(e.data)")
    set_source(ide, "qreg q[1]; h q; // here")
    ide.wait("heard.some(m => m.key === 'shared' && m.value.files['shared.qr2'].includes('// here'))", what="the change to be told to the other tabs")
    ide.js("other.postMessage({table: 'projects', key: 'shared', value: {main: 'shared.qr2', backend: 'exact', archived: false, files: {'shared.qr2': 'qreg q[4]; h q; // there'}}})")
    ide.wait("document.getElementById('src').value.includes('// there') && window.qr2ide.app.compiled?.qubits.length === 4", what="the change made in the other tab")
    ide.js("other.postMessage({table: 'projects', key: 'shared'})")
    ide.wait("window.qr2ide.app.project === null && document.getElementById('say').textContent.includes('another tab')", what="the notice of the deletion")
    check("// there" in ide.js("document.getElementById('src').value"), "the text should stay on the screen")
    ide.js("other.close(); fetch('/api/store/projects/shared', {method: 'DELETE'}).then(() => 1)")


@test
def figures_and_tables_can_be_taken_to_a_paper(ide):
    ide.open("03_quantum_teleportation")
    svg = ide.js("import('/js/circuit.js').then(m => m.circuitAsSvg())")
    root = xml.etree.ElementTree.fromstring(svg)
    words = [t.text for t in root.iter("{http://www.w3.org/2000/svg}text")]
    check(words.count("M") == 2 and "bob[0]" in words and "RY" in words, f"the drawing should have the gates and the names: {words}")
    check("NaN" not in svg and "undefined" not in svg, "the coordinates should be numbers")
    set_source(ide, "qreg a[1]; qreg b[2]; x a[0]; h b[1];")
    compile_now(ide)
    ide.js("document.getElementById('btn-run').click()")
    ide.wait("window.qr2ide.app.frame.pc === window.qr2ide.app.frame.total", what="the end of the program")
    rows = [r.split(",") for r in ide.js("import('/js/runs.js').then(m => m.amplitudesAsCsv())").strip().split("\n")]
    check(rows[0] == ["a", "b", "bits", "probability", "phase_rad"], f"header: {rows[0]}")
    check(sorted((r[0], r[1], r[2]) for r in rows[1:]) == [("1", "0", "001"), ("1", "2", "101")] and all(abs(float(r[3]) - 0.5) < 1e-6 for r in rows[1:]), f"rows: {rows}")


@test
def the_export_is_readable_or_for_hardware(ide):
    ide.open("04_grover_search")
    text = "window.qr2ide.app.docs.find(d => d.kind === 'export')?.text"
    ide.click("#btn-export")
    ide.wait(f"!!{text}", what="the exported tab")
    readable = ide.js(text)
    for piece in ("for int it in [0:iterations - 1] {", "inv @ compute_1", "ctrl(5) @ z", "// Same recipe"):
        check(piece in readable, f"the readable export should have `{piece}`")
    ide.click("#btn-export-hardware")
    ide.wait(f"!!{text} && !{text}.includes('for int')", what="the export for hardware")
    hardware = ide.js(text)
    check("inv @" not in hardware and "const" not in hardware and hardware.count("measure q[") == 6, "for hardware there are only gates and measurements")
    check(ide.js("window.qr2ide.app.docs.filter(d => d.kind === 'export').length") == 1, "one translation at a time")
    # Its Fourier transform is in a library, which can be saved too.
    names = "[...document.querySelectorAll('#doc-tabs .mini')].map(b => b.textContent)"
    check("qr2.inc" not in ide.js(names), "a program with no library has no file to save")
    ide.open("07_shor_n15_pure_gates")
    ide.click("#btn-export")
    ide.wait(f"!!{text}", what="the exported tab")
    check('include "qr2.inc";' in ide.js(text) and "qr2.inc" in ide.js(names), "the library can be saved next to the program")
    check("gate mod_exp_7_15" in ide.js("fetch('qr2.inc').then(r => r.text())"), "the server has the library")


@test
def both_languages_side_by_side(ide):
    ide.open("04_grover_search")
    rows = "[...document.querySelectorAll('#twin-hl .ln')].map(l => l.textContent)"
    marked = "[...document.querySelectorAll('#twin-hl .twin-mark')].map(l => l.textContent.trim())"
    caret = lambda text: ide.js(f"(() => {{ const s = document.getElementById('src'); s.focus(); const at = s.value.indexOf({json.dumps(text)}); s.setSelectionRange(at, at); }})(); 1")
    ide.click("#chk-twin")
    ide.wait(f"{rows}.length > 40", what="the other side")
    check("OpenQASM 3" in ide.text("#twin-name"), "it says which language it is")
    # The line of the caret, in both.
    caret("measure q -> c;")
    ide.wait(f"{marked}.join() === 'c = measure q;'", what="the matching line")
    check(ide.js("document.querySelector('#hl .twin-mark').textContent.includes('measure q -> c')"), "and its own is marked too")
    box = ide.js("(() => { const a = document.getElementById('twin-code').getBoundingClientRect(), b = document.querySelector('#twin-hl .twin-mark').getBoundingClientRect(); return b.top >= a.top && b.bottom <= a.bottom; })()")
    check(box, "the matching line is in view")
    # And the other way: a click takes the caret to where the line comes from.
    ide.js("[...document.querySelectorAll('#twin-hl .ln')].find(l => l.textContent.startsWith('for int it')).click(); 1")
    check(ide.js("(() => { const s = document.getElementById('src'); return s.value.slice(s.selectionStart).split('\\n')[0]; })()").startswith("for it in 0..iterations"), "the caret goes to the source line")
    # It follows what is typed; what does not compile leaves the last good one, and says so.
    set_source(ide, "qreg q[2]; creg c[2];\nh q[0];\ncnot q[0], q[1];\nmeasure q -> c;\n")
    ide.wait(f"{rows}.includes('cx q[0], q[1];')", what="the new translation")
    set_source(ide, "qreg q[2]; creg c[2];\nh q[0];\ncnot q[0], \nmeasure q -> c;\n")
    ide.wait("document.getElementById('twin-state').textContent.includes('not up to date: line 4')", what="the notice")
    check("cx q[0], q[1];" in ide.js(rows), "the last good translation stays")
    # OpenQASM on the left, `.qr2` on the right. It is remembered.
    ide.open("12_openqasm_common_language")
    ide.wait(f"document.getElementById('twin-name').textContent === '.qr2' && {rows}.some(l => l.startsWith('qreg '))", what="the program in .qr2")
    ide.click("#btn-twin-close")
    check(ide.js("document.getElementById('twin').hidden && !document.getElementById('chk-twin').checked"), "it closes")
    # A very large program is not worth reading here.
    ide.open("11_rsa_vault")
    ide.click("#chk-twin")
    ide.wait("document.getElementById('twin-state').textContent.startsWith('not shown')", what="the reason")
    ide.click("#chk-twin")
    ide.collect_errors()


@test
def an_openqasm_instruction_is_explained(ide):
    ide.open("12_openqasm_common_language")
    tip = "(document.getElementById('explain').hidden ? '' : document.getElementById('explain').textContent)"
    def rest(rows, text, dx=4):
        """The mouse, still on the first letters of `text`. A hand is never quite still: it
        moves again now and then, so a scroll that arrives late does not hide it for good."""
        ide.js(f"""clearInterval(window.__hand); (() => {{ const l = [...document.querySelectorAll('{rows} .ln')].find(l => l.textContent.includes({json.dumps(text)}));
          l.scrollIntoView({{block: 'center'}}); const w = document.createTreeWalker(l, NodeFilter.SHOW_TEXT); let n; while ((n = w.nextNode()) && !n.data.trim()) {{}}
          const g = document.createRange(); g.setStart(n, n.data.search(/\\S/)); g.setEnd(n, n.data.length);
          const move = () => {{ const r = g.getBoundingClientRect(), at = {{bubbles: true, clientX: r.left + {dx}, clientY: r.top + 6}}; document.elementFromPoint(at.clientX, at.clientY)?.dispatchEvent(new MouseEvent('mousemove', at)); }};
          setTimeout(move, 60); window.__hand = setInterval(move, 900); }})(); 1""")
    set_source(ide, "OPENQASM 3.0;\ninclude \"stdgates.inc\";\nqubit[2] q; bit[2] c;\nctrl @ x q[0], q[1];\nif (c == 1) { x q[0]; }\nc = measure q;\n")
    rest("#hl", "ctrl @")
    ide.wait(f"{tip} === 'X on q[1] when q[0] is 1 (a CNOT).'", what="the explanation")
    rest("#hl", "ctrl @", 300)
    ide.wait(f"{tip} === ''", what="nothing to explain past the end of the line")
    # On a line with two, the one under the mouse.
    rest("#hl", "if (c")
    ide.wait(f"{tip}.startsWith('What follows happens only if c, read as a number, is 1')", what="the condition")
    # The keyboard: the instruction at the caret.
    ide.js("clearInterval(window.__hand); (() => { const s = document.getElementById('src'); s.focus(); const at = s.value.indexOf('x q[0]; }'); s.setSelectionRange(at, at); s.dispatchEvent(new KeyboardEvent('keydown', {key: '.', ctrlKey: true, bubbles: true})); })(); 1")
    ide.wait(f"{tip}.startsWith('X on q[0]: 0 becomes 1')", what="the one at the caret")
    # `.qr2` has none; its translation does.
    ide.open("02_bell_and_spooky_collapse")
    ide.click("#chk-twin")
    ide.wait("document.querySelectorAll('#twin-hl .ln').length > 10", what="the other side")
    rest("#twin-hl", "cx alice")
    ide.wait(f"{tip}.includes('(a CNOT)')", what="the explanation on the other side")
    ide.click("#chk-twin")
    ide.collect_errors()


@test
def the_lesson_in_two_languages_and_its_exercises(ide):
    ide.open("12b_from_qr2_to_openqasm")
    ide.click("#chk-twin")
    # Every phrase of the lesson has its translation.
    ide.wait("[1, 2, 3, 4, 5, 6, 7].every(k => [...document.querySelectorAll('#twin-hl .ln')].some(l => l.textContent.includes(`PHRASE ${k}`)))", what="the seven phrases")
    ide.js("(() => { const s = document.getElementById('src'); s.focus(); const at = s.value.indexOf('compute {'); s.setSelectionRange(at, at); })(); 1")
    marked = "[...document.querySelectorAll('#twin-hl .twin-mark')].map(l => l.textContent.trim())"
    ide.wait(f"{marked}.some(l => l.startsWith('gate compute_1')) && {marked}.some(l => l.startsWith('inv @ compute_1'))", what="the gate and both of its uses")
    ide.click("#chk-twin")
    # One exercise in each direction.
    for name, ext, wrong, right in (
        ("701_write_openqasm", "qasm", "qreg q[3]; h q[0];", 'OPENQASM 3.0;\ninclude "stdgates.inc";\nqubit[3] q;\nh q[0];\nfor int i in [0:1] { cx q[i], q[i + 1]; }\nctrl(2) @ z q[0], q[1], q[2];\n'),
        ("702_read_openqasm", "qr2", 'OPENQASM 3.0;\nqubit[2] q;', "qreg q[2];\ndef turn(t) a, b { ry(t) a; cnot a, b; }\nturn(pi/3) q[0], q[1];\nx q[1]; ctrl(q[1]) h q[0]; x q[1];\ninv turn(pi/2) q[0], q[1];\n"),
    ):
        open_entry(ide, "e:" + name)
        ide.wait(f"window.qr2ide.app.docs[0].name === '{name}.{ext}'", what="the exercise, with the name of its language")
        set_source(ide, wrong)
        ide.click("#btn-ex-check")
        ide.wait("document.getElementById('ex-verdict').textContent.includes('Write this one in')", what="the language that is asked")
        set_source(ide, right)
        ide.click("#btn-ex-check")
        ide.wait("document.getElementById('ex-verdict').textContent.includes('Correct')", what="the right answer")
    ide.collect_errors()


@test
def an_openqasm_program_is_converted_to_qr2(ide):
    ide.open("12_openqasm_common_language")
    ide.click("#menu-project .menu-btn")
    check(ide.js("!document.getElementById('btn-export-qr2').hidden && document.getElementById('btn-export').hidden"), "an OpenQASM program offers the way back")
    ide.click("#btn-export-qr2")
    text = "window.qr2ide.app.docs.find(d => d.kind === 'export')?.text"
    ide.wait(f"!!{text}", what="the converted tab")
    converted = ide.js(text)
    check("\nqreg " in converted and "\nqubit" not in converted, "it should be `.qr2`")
    ide.js("[...document.querySelectorAll('#doc-tabs .mini')].find(b => b.textContent === 'open as program').click(); 1")
    ide.wait("window.qr2ide.app.docs.length === 1 && window.qr2ide.app.docs[0].name.endsWith('.qr2') && !!window.qr2ide.app.compiled", what="the program opened on its own")
    ide.click("#menu-project .menu-btn")
    check(ide.js("document.getElementById('btn-export-qr2').hidden && !document.getElementById('btn-export').hidden"), "a `.qr2` program is exported to OpenQASM")
    ide.collect_errors()


@test
def a_form_cannot_send_anything_out(ide):
    """The form of a program from somebody else: no network and no way to leave its frame."""
    import http.server, threading
    asked = []
    class Outside(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            asked.append(self.path); self.send_response(200); self.end_headers()
        def log_message(self, *_): pass
    outside = http.server.HTTPServer(("127.0.0.1", 0), Outside)
    threading.Thread(target=outside.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{outside.server_port}"
    ide.open("08_hello_form")
    ide.wait("window.qr2ide.app.panels.length === 1", what="the form")
    panel = ide.panel()
    panel.wait("document.readyState === 'complete'")
    panel.js(f"fetch('{url}/fetch').catch(() => 0); new Image().src = '{url}/image'; setTimeout(() => {{ location = '{url}/leave'; }}, 100); 1")
    panel.close()
    time.sleep(1)
    outside.shutdown()
    check(asked == [], f"the form reached the outside: {asked}")
    ide.collect_errors()


@test
def nothing_of_a_program_acts_on_the_next_one(ide):
    ide.open("08_hello_form")
    ide.wait("window.qr2ide.app.panels.length === 1", what="the form of the lesson")
    # A form that is still working when another lesson is opened.
    form = '<script>qr2.setParams({theta: 0.5}); setInterval(() => qr2.post("run"), 5)</script>'
    set_source(ide, f'param theta = 1; qreg q[1]; creg c[1]; rx(theta) q[0]; measure q -> c; ui panel = html """{form}""";')
    compile_now(ide)
    ide.wait("window.qr2ide.app.runs.total > 3", what="the runs of the form")
    open_entry(ide, "05_qft_waves_of_colour")
    ide.wait("!window.qr2ide.app.fresh && window.qr2ide.app.compiled", what="the next lesson")
    time.sleep(0.5)
    check(ide.js("window.qr2ide.app.runs.total") == 0 and ide.js("document.getElementById('next-lesson').hidden"), "the next lesson should wait for the user")
    check(ide.js("Object.keys(window.qr2ide.app.params).length") == 0, "values of the old form should be gone")
    # A program that does not compile does not show the previous one.
    open_entry(ide, "08_hello_form")
    ide.wait("window.qr2ide.app.panels.length === 1", what="the form again")
    ide.js("""(() => { const t = new DataTransfer(); t.items.add(new File(['qreg q[1]; nonsense q;'], 'bad.qr2')); window.dispatchEvent(new DragEvent('drop', {dataTransfer: t, cancelable: true})); })()""")
    ide.wait("document.getElementById('compile-info').classList.contains('err')", what="the error")
    check(ide.js("window.qr2ide.app.panels.length === 0 && !window.qr2ide.app.frame && document.getElementById('param-strip').hidden"), "the form and qubits of the previous program should be gone")
    check(ide.text("#open-name") == "bad.qr2", "the button should name the file")
    # What was changed in a lesson is still there on the way back.
    open_entry(ide, "01_superposition_and_phase")
    set_source(ide, "qreg q[7]; h q; // mine")
    open_entry(ide, "02_bell_and_spooky_collapse")
    open_entry(ide, "01_superposition_and_phase")
    check("// mine" in ide.js("document.getElementById('src').value"), "changes to a lesson should survive a visit to another one")
    ide.js("document.getElementById('btn-reload').click()")
    ide.click("#ask-yes")
    ide.wait("document.getElementById('src').value.includes('LESSON 1')", what="the original")
    check("// mine" not in ide.js("document.getElementById('src').value"), "the original lesson should come back when asked for")


@test
def engine_settings_belong_to_each_program(ide):
    ide.open("01_superposition_and_phase")
    new_project(ide, "noisy")
    ide.wait("window.qr2ide.app.project === 'noisy' && window.qr2ide.app.compiled", what="the new project")
    engine = lambda: ide.js("[document.getElementById('sel-backend').value, document.getElementById('eng-camps').checked, +document.getElementById('eng-n1').value]")
    ide.js("(() => { const set = (id, k, v) => { const e = document.getElementById(id); e[k] = v; e.dispatchEvent(new Event('change')); }; set('sel-backend', 'value', 'mps'); set('eng-camps', 'checked', true); set('eng-n1', 'value', '2'); })()")
    time.sleep(0.5)
    new_project(ide, "plain")
    ide.wait("window.qr2ide.app.project === 'plain'", what="another project")
    check(engine() == ["exact", False, 0], f"a new project starts from the exact, ideal engine: {engine()}")
    open_entry(ide, "p:noisy")
    check(engine() == ["mps", True, 2], f"a project keeps its engine: {engine()}")
    open_entry(ide, "e:101_flip")
    check(engine() == ["exact", False, 0], f"exercises are ideal: {engine()}")
    ide.js("fetch('/api/store/projects', { method: 'DELETE' }).then(r => r.json())")


@test
def the_program_compiles_while_it_is_written(ide):
    ide.open("01_superposition_and_phase")
    set_source(ide, "qreg q[3]; hhh q;")
    ide.wait("document.getElementById('compile-info').textContent.includes('hhh')", what="the error of what is being typed")
    set_source(ide, "qreg q[3]; /* \U0001F600\U0001F600 */ hhh q;")
    ide.wait("window.qr2ide.app.compileError?.col === 21", what="the new position")
    ide.js("document.getElementById('btn-error').click()")
    check(ide.js("document.getElementById('src').value.slice(document.getElementById('src').selectionStart)") == "hhh q;", "the caret should land on the word")
    set_source(ide, "qreg q[3]; h q;")
    ide.wait("window.qr2ide.app.compiled?.qubits.length === 3", what="the corrected program")
    # A long batch does not hold up another lesson.
    set_source(ide, "qreg q[14]; creg c[14]; for i in 0..60 { h q; measure q -> c; }")
    ide.js("window.qr2ide.app.dirty = true; document.getElementById('many-count').value = '1000000'")
    ide.click("#btn-many")
    ide.wait("document.getElementById('st-state').textContent.includes('runs')", what="the batch")
    open_entry(ide, "02_bell_and_spooky_collapse")
    ide.wait("window.qr2ide.app.compiled?.qubits.length === 2 && !document.getElementById('st-state').textContent.includes('runs')", timeout=5, what="the lesson chosen during the batch")


@test
def drawings_survive_any_result(ide):
    ide.open("01_superposition_and_phase", mode="lab")
    # As many different outcomes as an array cannot be spread over.
    ide.js("(() => { const a = window.qr2ide.app; a.compiled.cregs = [{name: 'c', start: 0, size: 20}]; for (let i = 0; i < 400000; i++) a.runs.seen.set(String(i), {cregs: {c: i}, count: 1}); a.runs.total = 400000; })()")
    ide.js("document.querySelector('[data-out=spectrum]').click(); document.querySelector('[data-spec=shots]').click()")
    time.sleep(0.6)
    ide.collect_errors()
    check(not ide.errors, f"drawing should not fail: {ide.errors}")
    set_source(ide, "qreg q[70]; creg c[1]; x q[69]; measure q[69] -> c[0];")
    ide.js("(() => { const e = document.getElementById('sel-backend'); e.value = 'clifford'; e.dispatchEvent(new Event('change')); })()")
    ide.wait("window.qr2ide.app.compiled?.qubits.length === 70", what="70 qubits")
    ide.click("#btn-run")
    ide.wait("window.qr2ide.app.runs.total === 1", what="the run")
    check(ide.js("window.qr2ide.app.frame.top.length") == 0, "above 64 qubits no basis state should be made up")


@test
def damaged_files_are_set_aside_not_erased(ide):
    ide.open("01_superposition_and_phase")
    kept = {}
    for name in ("ai.json", "ibm_jobs.json"):
        path = os.path.join(ide.tmp, "config", name)
        kept[path] = open(path).read() if os.path.exists(path) else None
        with open(path, "w") as f:
            f.write('{"half a file')
    ide.js("fetch('/api/ai/forget', {method: 'POST', headers: {'content-type': 'application/json'}, body: JSON.stringify({provider: 'openai'})}).then(r => r.json())")
    # Straight to the server: in the page IBM is a stand-in.
    urllib.request.urlopen(urllib.request.Request(ide.base + "/api/ibm/jobs/none/forget", method="POST")).read()
    for path, before in kept.items():
        check(open(path + ".damaged").read() == '{"half a file', f"{path} should have been kept")
        os.remove(path + ".damaged"); os.remove(path)
        if before is not None:
            with open(path, "w") as f:
                f.write(before)


@test
def surface_code_panel_shows_the_threshold(ide):
    ide.open("14b_surface_code")
    panel = ide.panel()
    panel.wait("!!document.querySelector('#go')", what="the panel's button")
    panel.js("document.querySelector('#n').value = 100000; document.querySelector('#go').click()")
    note = panel.wait("(t => /threshold|Error/.test(t) && t)(document.getElementById('note').textContent)", timeout=60, what="the comparison")
    rates = [float(panel.js(f"document.getElementById('dec{d}').textContent").split()[0]) for d in (3, 5)]
    panel.close()
    # Averages of 14 batches at a noise of 0.2 %: 0.46 % and 0.12 %. The margins are about
    # five standard deviations; matching without weights gives 0.54 % and 0.17 %.
    check(note.startswith("Below the threshold"), f"0.2 % of noise is below the threshold: {note}")
    check(0.35 < rates[0] < 0.57 and 0.06 < rates[1] < 0.18, f"unexpected logical error rates: {rates}")


@test
def noise_settings_reach_the_engine(ide):
    ide.open("01_superposition_and_phase")
    set_noise = lambda id, v: ide.js(f"(() => {{ const e = document.getElementById('{id}'); e.value = '{v}'; e.dispatchEvent(new Event('change', {{bubbles: true}})); }})()")
    set_noise("eng-nd", 100)
    ide.wait("document.getElementById('eng-noise-info').textContent.includes('decay 100 %')", what="the decay in the engine's answer")
    # With certain decay nothing stays in |1>.
    set_source(ide, "qreg q[1];\ncreg c[1];\nx q[0];\nmeasure q -> c;\n")
    compile_now(ide)
    ide.wait("window.qr2ide.app.compiled.stats && document.getElementById('compile-info').textContent.startsWith('✓') && window.qr2ide.app.compiled.qubits.length === 1", what="the program")
    ide.click("#btn-run")
    ide.wait("document.getElementById('st-state').dataset.state === 'finished'", what="the end of the run")
    check("c = 0" in ide.text("#creg-line"), f"|1> should have decayed: {ide.text('#creg-line')}")
    # The Clifford backend explains why it cannot do it.
    ide.js("(() => { const e = document.getElementById('sel-backend'); e.value = 'clifford'; e.dispatchEvent(new Event('change', {bubbles: true})); })()")
    ide.wait("document.getElementById('compile-info').textContent.includes('damping')", what="the explanation")
    set_noise("eng-nd", 0)
    ide.wait("document.getElementById('compile-info').textContent.startsWith('✓')", what="a clean compile without decay")


@test
def ibm_connection_form(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.connected = false")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-signin').hidden", what="the connection form")
    check(ide.js("document.getElementById('ibm-key').type") == "password", "the API key field must hide what is typed")
    fill = lambda key, crn: ide.js(f"document.getElementById('ibm-key').value = {json.dumps(key)}; document.getElementById('ibm-crn').value = {json.dumps(crn)}; document.getElementById('ibm-connect').click()")
    fill("k" * 44, "not-a-crn")
    ide.wait("!document.getElementById('ibm-error').hidden", what="the error for a bad CRN")
    check("crn:" in ide.text("#ibm-error"), "the error should explain what a CRN looks like")
    fill("k" * 44, "crn:v1:example")
    ide.wait("!document.getElementById('ibm-main').hidden", what="the connected view")
    check(ide.js("document.getElementById('ibm-key').value") == "", "the key must be cleared from the form once sent")
    check("k" * 8 not in ide.js("document.documentElement.outerHTML"), "the key must not stay anywhere in the page")
    check(ide.js("document.getElementById('btn-ibm').dataset.on") == "1", "the toolbar dot should turn on")


@test
def ibm_practice_devices_need_no_account(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.connected = false")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-signin').hidden", what="the connection form")
    ide.click("#ibm-practice")
    ide.wait("document.querySelectorAll('.ibm-device.practice').length === 1", what="the practice device")
    check(ide.js("document.getElementById('ibm-signin').hidden") and not ide.js("document.getElementById('ibm-practice-note').hidden"), "practice mode replaces the form")
    check("copy of ibm_example_a" in ide.text(".ibm-device.selected"), ide.text(".ibm-device.selected"))
    ide.wait("document.getElementById('ibm-prep').textContent.includes('two-qubit gate')", what="the translation for the copy")
    check(ide.js("document.getElementById('ibm-send').hidden && document.getElementById('ibm-mitigation').hidden"), "a copy is never sent: no Run button, no mitigation")
    check(ide.text("#ibm-local") == "Simulate on fake_example", ide.text("#ibm-local"))
    check("uses no IBM time" in ide.text("#ibm-usage"), ide.text("#ibm-usage"))
    ide.click("#ibm-local")
    ide.wait("!!document.querySelector('.ibm-job.open .ibm-hist')", what="the simulation on the copy")
    check("this practice copy keeps" in ide.text(".ibm-job.open"), ide.text(".ibm-job.open"))
    # Back to the form, and connected: real devices come first.
    ide.click("[data-ibm-tab=run]")
    ide.click("#ibm-to-signin")
    ide.wait("!document.getElementById('ibm-signin').hidden", what="the form again")
    ide.js("document.getElementById('ibm-key').value = 'k'.repeat(44); document.getElementById('ibm-crn').value = 'crn:v1:example'; document.getElementById('ibm-connect').click()")
    ide.wait("document.querySelectorAll('.ibm-device').length === 3", what="real and practice devices")
    check(ide.js("document.querySelector('.ibm-device.selected').dataset.device") == "ibm_example_a", "a real device is picked first")
    check(not ide.js("document.getElementById('ibm-send').hidden"), "a real device can be sent to")
    ide.click("#ibm-close")


@test
def ibm_run_local_and_on_device(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.click("#btn-ibm")
    ide.wait("document.querySelectorAll('.ibm-device').length === 3", what="the device cards")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('two-qubit gate')", what="the translation summary")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    check("latest calibration" in ide.text("#ibm-prep"), "the dialog should say the qubits were picked from the calibration")
    ide.click("#ibm-local")
    ide.wait("!!document.querySelector('.ibm-job.open .ibm-hist')", what="the local simulation result")
    check("Simulated here" in ide.text(".ibm-job.open"), "a local run should be labelled as simulated here")
    check("Nothing was sent to IBM" in ide.text(".ibm-job.open"), "a local run should say nothing was sent")
    ide.click("[data-ibm-tab=run]")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button again")
    check("9 min 48 s left of 10 min" in ide.text("#ibm-usage"), ide.text("#ibm-usage"))
    ide.js("document.getElementById('ibm-limit').value = '45'")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip').textContent === 'Completed'", timeout=15, what="the job completing")
    check(ide.js("window.__ibm.lastBody.max_seconds") == 45, "the time limit should travel with the job")
    body = ide.text(".ibm-job.open")
    body = body.replace("\u00a0", " ")
    check("limit 45 s · 3 s of device time" in body, f"the limit and the time used should be shown: {body[-200:]}")
    check(ide.js("localStorage.getItem('qr2.ibm.limit')") == "45", "the limit should be remembered")
    check(ide.js("window.__ibm.lastBody.mitigation.twirling && window.__ibm.lastBody.mitigation.dd") is True, "both mitigations are on by default")
    check(ide.js("window.__ibm.lastBody.observables") == "", "counts carry no observables")
    check("Error mitigation on the device: twirling of gates and readouts, dynamical decoupling (XpXm)." in body, body[-300:])
    check("93.9 %" in body and "97.1 %" in body, f"device and model agreement should both be shown: {body[:200]}")
    check(ide.js("document.querySelectorAll('.ibm-job.open .ibm-row').length") == 4, "four outcomes expected")
    check(ide.js("document.querySelectorAll('.ibm-job.open .ibm-row:first-child .ibm-bars > div').length") == 3, "three series per outcome: device, local with noise, ideal")
    ide.click(".ibm-job.open [data-forget]")
    ide.wait("document.querySelectorAll('.ibm-job').length === 1", what="the job leaving the list")
    ide.key("Escape", vk=27)
    ide.wait("document.getElementById('ibm').hidden", what="Escape closing the dialog")


def ionq_tab(ide, connected=True):
    ide.open("02_bell_and_spooky_collapse")
    ide.js(f"window.__ionq.connected = {json.dumps(connected)}")
    ide.click("#btn-ibm")
    ide.click("#remote-tabs [data-provider=ionq]")


@test
def ionq_connection_form(ide):
    ionq_tab(ide, connected=False)
    ide.wait("!document.getElementById('ionq-signin').hidden", what="the connection form")
    check(ide.js("document.getElementById('ibm-main').getClientRects().length") == 0, "IBM's side must not show under IonQ's tab")
    check(ide.js("document.getElementById('ionq-key').type") == "password", "the API key field must hide what is typed")
    fill = lambda key: ide.js(f"document.getElementById('ionq-key').value = {json.dumps(key)}; document.getElementById('ionq-connect').click()")
    fill("short")
    ide.wait("!document.getElementById('ionq-error').hidden", what="the error for a bad key")
    check("does not look like" in ide.text("#ionq-error"), ide.text("#ionq-error"))
    fill("k" * 32)
    ide.wait("!document.getElementById('ionq-main').hidden", what="the connected view")
    check(ide.js("document.getElementById('ionq-key').value") == "", "the key must be cleared from the form once sent")
    check("k" * 8 not in ide.js("document.documentElement.outerHTML"), "the key must not stay anywhere in the page")
    check(ide.js("document.getElementById('btn-ibm').dataset.ionq") == "1", "the toolbar dot should turn on")
    # The dialog opens where it was left; the command palette goes to the provider it names.
    ide.key("Escape", vk=27)
    ide.click("#btn-ibm")
    check(ide.js("document.getElementById('ibm').dataset.provider") == "ionq", "the last tab is remembered")
    ide.js("window.openRemote('ibm', 'jobs')")
    check(ide.js("document.getElementById('ionq-main').getClientRects().length") == 0, "IonQ's side must not show under IBM's tab")
    ide.click("#ibm-close")


@test
def ionq_practice_copies_need_no_account(ide):
    ionq_tab(ide, connected=False)
    ide.wait("!document.getElementById('ionq-signin').hidden", what="the connection form")
    ide.click("#ionq-practice")
    ide.wait("document.querySelectorAll('#ionq-devices .ibm-device').length === 2", what="the two practice copies")
    ide.wait("!document.getElementById('ionq-local').disabled", what="the Simulate button")
    check(ide.js("document.getElementById('ionq-send').hidden"), "a copy is never sent")
    check(ide.text("#ionq-local") == "Simulate on fake_forte", ide.text("#ionq-local"))
    ide.click("[data-device=fake_aria]")
    ide.wait("document.getElementById('ionq-prep').textContent.includes('ms gate')", what="Aria's own two-qubit gate")
    ide.wait("!document.getElementById('ionq-local').disabled", what="the Simulate button for Aria")
    ide.click("#ionq-local")
    ide.wait("!!document.querySelector('#ionq-joblist .open .ibm-hist')", what="the simulation on the copy")
    check("Nothing was sent to IonQ" in ide.text("#ionq-joblist .open"), ide.text("#ionq-joblist .open"))
    ide.js("window.openRemote('ibm')")
    ide.click("#ibm-close")


@test
def compare_devices(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ionq.connected = true")
    ide.click("#btn-ibm")
    ide.click("#remote-tabs [data-provider=compare]")
    ide.wait("!!document.querySelector('#remote-compare .cmp-best')", what="the recommendation")
    text = ide.text("#remote-compare")
    check("Recommended: ibm_example_a" in text and "fake_forte" in text and "forte-1" in text, text)
    check("34 jobs" in text and "about 3 s of your time at IBM" in text and "typical rates" in text, text)
    check("qpu.forte-enterprise-1" in text and "about 10.24 USD" in text and "not sent by this version" in text, text)
    check("qpu.forte-1" not in text and "\nideal" not in text, "only what can be used and makes errors: " + text)
    check(ide.js("document.querySelector('#remote-compare tr.best th').textContent").startswith("ibm_example_a"), "the recommended row is marked")
    check(ide.js("window.__ibm.sent + window.__ionq.sent") == 0, "comparing sends nothing")
    check(ide.js("document.getElementById('ibm-main').getClientRects().length + document.getElementById('ionq-main').getClientRects().length") == 0, "only the comparison shows")
    # Using one opens it on its provider's side.
    ide.js("[...document.querySelectorAll('#remote-compare tr')].find((r) => r.textContent.startsWith('aria-1')).querySelector('button').click()")
    ide.wait("document.querySelector('#ionq-devices .selected')?.dataset.device === 'aria-1' && !document.getElementById('ionq-send').disabled", what="the device that was chosen")
    # A provider that fails does not hide the other one, and it can be cancelled.
    ide.js("window.__ibm.devicesError = 'The network is down.'; window.openRemote('compare')")
    ide.wait("document.getElementById('remote-compare').textContent.includes('IBM: The network is down.') && !!document.querySelector('.cmp-best')", what="the comparison without IBM")
    ide.js("window.__ibm.devicesError = ''; window.openRemote('compare'); document.querySelector('[data-cmp=cancel]').click()")
    check("cancelled" in ide.text("#remote-compare"), ide.text("#remote-compare"))
    # Closed in this tab, the dialog opens on a provider again.
    ide.click("#ibm-close")
    ide.click("#btn-ibm")
    check(ide.js("document.getElementById('ibm').dataset.provider") == "ionq", "the last provider is remembered, not the comparison")
    ide.js("window.openRemote('ibm')")
    ide.click("#ibm-close")


@test
def ionq_send_and_compare(ide):
    ionq_tab(ide)
    ide.wait("document.querySelector('#ionq-devices .selected')?.dataset.device === 'forte-1'", what="a noisy simulator picked first")
    ide.wait("!document.getElementById('ionq-send').disabled", what="the Send button")
    check("no swaps" in ide.text("#ionq-prep"), ide.text("#ionq-prep"))
    # Without rates there is no local model to offer.
    ide.click("[data-device=forte-enterprise-1]")
    ide.wait("!document.getElementById('ionq-send').disabled", what="the Send button for Forte Enterprise 1")
    check(ide.js("document.getElementById('ionq-local').hidden") and "no local model" in ide.text("#ionq-note"), ide.text("#ionq-note"))
    ide.click("[data-device=forte-1]")
    ide.wait("!document.getElementById('ionq-send').disabled", what="the Send button again")
    # The local work can be stopped, and then nothing leaves.
    ide.js("window.__ionq.slow = true")
    ide.click("#ionq-send")
    ide.wait("document.getElementById('ionq-local').textContent.includes('Stop')", what="the Stop button")
    ide.click("#ionq-local")
    ide.wait("document.getElementById('ionq-error').textContent.includes('Nothing was sent')", what="the stopped job")
    ide.js("window.__ionq.slow = false")
    ide.click("#ionq-send")
    ide.wait("document.querySelector('#ionq-joblist .open .ibm-chip')?.textContent === 'Completed'", timeout=15, what="the job completing")
    check(ide.js("window.__ionq.lastBody.backend") == "forte-1" and ide.js("window.__ionq.lastBody.shots") == 1024, "the simulator and the shots travel with the job")
    body = ide.text("#ionq-joblist .open")
    check("99.1" in body and "99.8" in body and "noise seed 481516" in body, body)
    check(ide.js("document.querySelectorAll('#ionq-joblist .open .ibm-row:first-child .ibm-bars > div').length") == 3, "three series per outcome: IonQ, local with noise, ideal")
    # A large circuit: how it was simulated here, and no figure when no outcome repeats.
    ide.js("Object.assign(window.__ionq.jobs[0], { approximate: { runs: 300, kept: 0.95 }, too_spread: true })")
    ide.click("#ionq-joblist [data-job]")
    ide.js("window.openRemote('ionq', 'jobs')")
    ide.click("#ionq-joblist [data-job]")
    ide.wait("document.getElementById('ionq-joblist').textContent.includes('matrix product states')", what="how it was simulated")
    body = ide.text("#ionq-joblist .open")
    check("300 of the 1,024 runs" in body and "kept 95.0" in body and "different outcome" in body and "99.1" not in body, body)
    ide.click("#ionq-joblist [data-act=forget]")
    ide.wait("document.getElementById('ionq-joblist').textContent.includes('No jobs yet')", what="the job leaving the list")
    ide.js("window.openRemote('ibm')")
    ide.click("#ibm-close")


@test
def a_refusal_offers_what_can_be_done(ide):
    ide.open("02_bell_and_spooky_collapse")
    # Fewer rounds of a loop, with one click, on both sides.
    set_source(ide, "qreg q[1]; creg ok[1]; int tries = 0; while (ok[0] == 0) { h q[0]; measure q[0] -> ok[0]; }")
    ide.js("window.__ionq.connected = true")
    for provider, device in (("ionq", "forte-1"), ("ibm", "ibm_example_a")):
        ide.js(f"window.openRemote('{provider}', 'run', '{device}')")
        ide.wait(f"!!document.querySelector('#{provider}-prep [data-tr=fewer]')", what="the offer of fewer rounds")
        check(ide.js(f"document.querySelector('#{provider}-prep code').textContent").startswith("cnot"), "the example is shown as code")
        ide.click(f"#{provider}-prep [data-tr=fewer]")
        ide.wait(f"document.querySelector('#{provider}-prep [data-rounds]')?.value === '5'", what="the program with five rounds")
    # Expectation values do not take decisions: measured counts, with one click.
    set_source(ide, "qreg q[2]; creg c[1]; h q[0]; measure q[0] -> c[0]; if (c[0] == 1) x q[1];")
    ide.js("window.openRemote('ibm', 'run')")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the program for measured counts")
    ide.click("[data-kind=estimator]")
    ide.wait("!!document.querySelector('#ibm-prep [data-tr=counts]')", what="the offer of measured counts")
    ide.click("#ibm-prep [data-tr=counts]")
    ide.wait("!document.getElementById('ibm-send').disabled && document.querySelector('[data-kind=sampler]').classList.contains('active')", what="the program for measured counts")
    ide.click("#ibm-close")


@test
def ionq_sweep_in_one_job(ide):
    ide.open("02_bell_and_spooky_collapse")
    set_source(ide, "param theta = 0.5;\nqreg q[2];\ncreg c[2];\nry(theta) q[0];\ncnot q[0], q[1];\nmeasure q -> c;\n")
    ide.js("window.__ionq.connected = true; window.openRemote('ionq', 'run', 'forte-1')")
    ide.wait("!document.getElementById('ionq-sweep').hidden", what="the sweep row for a program with a param")
    ide.click("#ionq-sweep-on")
    ide.js("{ const v = document.getElementById('ionq-sweep-values'); v.value = '0:pi:5'; v.dispatchEvent(new Event('input')) }")
    check("5 values in one job" in ide.text("#ionq-sweep-note"), ide.text("#ionq-sweep-note"))
    ide.wait("!document.getElementById('ionq-send').disabled", what="the Send button")
    ide.click("#ionq-send")
    ide.wait("document.querySelectorAll('#ionq-joblist .open .ibm-chart circle.device').length === 5", timeout=15, what="one point of IonQ per value")
    body = ide.text("#ionq-joblist .open")
    check("theta at 5 values" in body and "5 values in one job" in body, body[:300])
    check(ide.js("window.__ionq.lastBody.sweep.name") == "theta" and ide.js("window.__ionq.jobs.length") == 1, "one job for all the values")
    # A quantum computer takes one program at a time.
    ide.js("window.openRemote('ionq', 'run', 'qpu.forte-enterprise-1')")
    ide.wait("document.getElementById('ionq-price').textContent.includes('USD')", what="the price")
    check(ide.js("document.getElementById('ionq-sweep').hidden"), "no sweep on a quantum computer")
    ide.js("window.openRemote('ionq', 'run', 'forte-1')")
    ide.wait("!document.getElementById('ionq-sweep').hidden", what="the sweep row again")
    ide.click("#ionq-sweep-on")
    ide.js("window.openRemote('ionq', 'jobs')")
    ide.click("#ionq-joblist [data-job]")
    ide.js("document.querySelector('#ionq-joblist [data-job]').click()")
    ide.js("document.querySelector('#ionq-joblist [data-act=forget]')?.click()")
    ide.wait("document.getElementById('ionq-joblist').textContent.includes('No jobs yet')", what="the job leaving the list")
    ide.js("window.openRemote('ibm')")
    ide.click("#ibm-close")


@test
def ionq_quantum_computer_shows_its_price_and_asks(ide):
    ionq_tab(ide)
    ide.wait("document.querySelector('#ionq-devices .selected')?.dataset.device === 'forte-1'", what="a simulator picked first, never a machine")
    ide.js("document.getElementById('ionq-shots').value = 1000; document.querySelector('[data-device=\"qpu.forte-enterprise-1\"]').click()")
    ide.wait("document.getElementById('ionq-price').textContent.includes('15.00 USD')", what="the price, with debiasing")
    text = ide.text("#ionq-price")
    check("queue about 6 h" in text and "does not send it" in text and ide.js("document.getElementById('ionq-send').disabled"), text)
    # Debiasing needs 500 shots, and the price follows what is asked for.
    ide.js("const s = document.getElementById('ionq-shots'); s.value = 200; s.dispatchEvent(new Event('input'))")
    ide.wait("document.getElementById('ionq-price').textContent.includes('2.00 USD')", what="the price of fewer shots")
    check(ide.js("document.getElementById('ionq-debias').disabled && window.__ionq.lastEstimate.debias === false"), "no debiasing with 200 shots")
    ide.js("s.value = 1000; s.dispatchEvent(new Event('input'))")
    ide.wait("document.getElementById('ionq-price').textContent.includes('15.00 USD')", what="the first price again")
    # Where sending is on: a question first, and "Not now" sends nothing.
    ide.js("window.__ionq.sends(true); window.openRemote('ionq', 'run')")
    ide.wait("document.getElementById('ionq-send').textContent.startsWith('Run on qpu.') && !document.getElementById('ionq-send').disabled", what="the Run button")
    ide.click("#ionq-send")
    check("Run on qpu.forte-enterprise-1 for about 15.00 USD?" in ide.text("#ionq-price"), ide.text("#ionq-price"))
    ide.click("#ionq-no")
    check(ide.js("window.__ionq.jobs.length") == 0 and not ide.js("!!document.getElementById('ionq-pay')"), "Not now sends nothing")
    ide.click("#ionq-send")
    ide.click("#ionq-pay")
    ide.wait("document.querySelector('#ionq-joblist .open .ibm-chip')?.textContent === 'Completed'", timeout=15, what="the job completing")
    body = ide.text("#ionq-joblist .open")
    check("qpu.forte-enterprise-1" in body and "debiased" in body and "about 15.00 USD" in body, body)
    check(ide.js("JSON.stringify(window.__ionq.lastBody.accepted)") == '{"value":15,"unit":"usd"}', "the accepted price travels with the job")
    ide.js("window.__ionq.sends(false)")
    ide.click("#ionq-joblist [data-act=forget]")
    ide.wait("document.getElementById('ionq-joblist').textContent.includes('No jobs yet')", what="the job leaving the list")
    ide.js("document.getElementById('ionq-shots').value = 1024; window.openRemote('ionq', 'run')")
    ide.click("[data-device=forte-1]")
    ide.js("window.openRemote('ibm')")
    ide.click("#ibm-close")


@test
def ionq_says_what_it_rewrites_and_what_it_does_not_run(ide):
    ide.open("03_quantum_teleportation")
    ide.js("window.openRemote('ionq', 'run')")
    # Teleportation decides on measured bits: IonQ gets controlled gates instead.
    ide.wait("!!document.querySelector('#ionq-prep .remote-rewrites')", what="the rewrite")
    check("deferred measurement" in ide.text("#ionq-prep .remote-rewrites"), ide.text("#ionq-prep"))
    check(not ide.js("document.getElementById('ionq-local').disabled"), "a rewritten program can be simulated")
    # A loop that runs as long as the coin says is written out some times, and how many can be chosen.
    ide.js("window.qr2ide.app.docs[0].text = 'qreg q[1]; creg c[1]; measure q[0] -> c[0]; while (c[0] == 0) { h q[0]; measure q[0] -> c[0]; }'")
    ide.click("[data-device=forte-1]")
    ide.wait("document.getElementById('ionq-prep').textContent.includes('written out 8 times')", what="the loop written out")
    ide.js("(() => { const i = document.querySelector('#ionq-prep [data-rounds]'); i.value = 99; i.dispatchEvent(new Event('change', { bubbles: true })); })()")
    ide.wait("document.getElementById('ionq-prep').textContent.includes('written out 16 times')", what="the most rounds there can be")
    # Too many decisions cannot be written out.
    ide.js("window.qr2ide.app.docs[0].text = 'qreg q[1]; creg c[1]; int ones = 0;'")
    ide.click("[data-device=forte-1]")
    ide.wait("document.getElementById('ionq-prep').textContent.includes('too many to write')", what="the reason")
    check(ide.js("document.getElementById('ionq-send').disabled && document.getElementById('ionq-local').disabled"), "a refused program cannot be sent")
    # Measured in the middle: the measurement moves to the end, with one more qubit…
    ide.js("window.qr2ide.app.docs[0].text = 'qreg q[1]; creg c[2]; h q[0]; measure q[0] -> c[0]; h q[0]; measure q[0] -> c[1];'")
    ide.click("[data-device=forte-1]")
    ide.wait("document.getElementById('ionq-prep').textContent.includes('moved to the end')", what="the measurement moved")
    check("+1 qubit" in ide.text("#ionq-prep") and "native gates" in ide.text("#ionq-prep"), ide.text("#ionq-prep"))
    # … if there is room for it. Without it, the noisy simulators fail and `ideal` does not.
    ide.js("window.qr2ide.app.docs[0].text = 'qreg q[29]; creg c[2]; h q[0]; measure q[0] -> c[0]; h q[0]; measure q[0] -> c[1];'")
    ide.click("[data-device=forte-1]")
    ide.wait("document.getElementById('ionq-prep').textContent.includes('fail with programs that measure in the middle')", what="the warning")
    ide.click("[data-device=ideal]")
    ide.wait("document.getElementById('ionq-prep').textContent.includes('OpenQASM 3')", what="the translation for ideal")
    check("fail with programs" not in ide.text("#ionq-prep"), "ideal needs no warning")
    ide.js("window.openRemote('ibm')")
    ide.click("#ibm-close")


@test
def ibm_expectation_values(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    check(ide.js("document.getElementById('ibm-observables-box').hidden"), "counts by default: no observables")
    ide.click("[data-kind=estimator]")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('two-qubit gate')", what="the translation without measurements")
    check(not ide.js("document.getElementById('ibm-observables-box').hidden"), "the observables box shows")
    check(ide.js("document.getElementById('ibm-observables').value") == "ZZ", "a first guess: Z on every qubit")
    check(ide.js("[...document.querySelectorAll('#ibm-mitigation .ibm-est-only')].every((l) => !l.hidden)"), "TREX and ZNE are offered")
    ide.js("document.getElementById('ibm-observables').value = 'ZZ\\nXX'; document.getElementById('ibm-zne').checked = true")
    ide.click("#ibm-local")
    ide.wait("!!document.querySelector('.ibm-job.open .ibm-values')", what="the local values")
    table = ide.text(".ibm-job.open .ibm-values")
    check("Model, corrected" in table and "XX" in table and "0.996" in table, table)
    check("zero-noise extrapolation" in ide.text(".ibm-job.open"), ide.text(".ibm-job.open"))
    ide.click("[data-ibm-tab=run]")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button again")
    check(ide.js("document.getElementById('ibm-observables').value") == "ZZ\nXX", "the observables stay")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip').textContent === 'Completed'", timeout=15, what="the job completing")
    body = ide.js("window.__ibm.lastBody")
    check(body["observables"] == "ZZ\nXX" and body["mitigation"]["trex"] and body["mitigation"]["zne"], str(body))
    check("0.951" in ide.text(".ibm-job.open .ibm-values") and "± 0.011" in ide.text(".ibm-job.open .ibm-values"), ide.text(".ibm-job.open .ibm-values"))
    check("expectation values · 2 observables" in ide.text(".ibm-job.open"), ide.text(".ibm-job.open"))
    # A practice copy keeps only the corrections the local model can show.
    ide.click("[data-ibm-tab=run]")
    ide.click("[data-device=fake_example]")
    ide.wait("document.getElementById('ibm-send').hidden", what="the practice copy")
    check(ide.js("!document.getElementById('ibm-mitigation').hidden && document.getElementById('ibm-twirl').parentElement.hidden && !document.getElementById('ibm-trex').parentElement.hidden"), "practice: TREX and ZNE only")
    # Back to counts, for the tests that follow.
    ide.click("[data-kind=sampler]")
    check(ide.js("document.getElementById('ibm-observables-box').hidden && document.getElementById('ibm-mitigation').hidden"), "counts again")
    ide.click("#ibm-close")


@test
def ibm_local_work_can_be_stopped(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    before = ide.js("window.__ibm.jobs.length")
    ide.js("window.__ibm.slow = true")
    for button in ("#ibm-local", "#ibm-send"):   # also a job for the device, while its prediction is computed
        ide.click(button)
        ide.wait("document.getElementById('ibm-local').textContent === '■ Stop'", what="the Stop button")
        check(ide.js("document.getElementById('ibm-send').disabled"), "a second job must wait")
        ide.click("#ibm-local")
        ide.wait("document.getElementById('ibm-local').textContent === 'Simulate here first' && !document.getElementById('ibm-send').disabled", what="the buttons as they were")
        check("Nothing was sent to IBM" in ide.text("#ibm-error"), "it should say that nothing was sent")
    check(ide.js("window.__ibm.jobs.length") == before, "a stopped job must not be in the list")
    ide.js("window.__ibm.slow = false")
    ide.click("#ibm-close")


@test
def ibm_says_when_a_program_decides_while_it_runs(ide):
    ide.open("03_quantum_teleportation")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('two-qubit gate')", what="the translation summary")
    check("decides while it runs: 2 if blocks" in ide.text("#ibm-prep"), ide.text("#ibm-prep"))
    check(not ide.js("document.getElementById('ibm-send').disabled"), "a dynamic circuit can be sent")
    ide.click("#ibm-close")


@test
def ibm_fractional_gates(ide):
    ide.open("02_bell_and_spooky_collapse")
    set_source(ide, "qreg q[2];\ncreg c[2];\nh q[0];\nctrl(q[0]) ry(0.7) q[1];\nmeasure q -> c;\n")
    ide.click("#btn-ibm")
    ide.wait("!!document.getElementById('ibm-fractional')", what="the fractional gates choice")
    check(ide.js("document.getElementById('ibm-fractional').checked"), "on by default where the device offers them")
    check("1 of them rzz" in ide.text("#ibm-prep"), ide.text("#ibm-prep"))
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    ide.click("#ibm-send")
    ide.wait("!!document.querySelector('.ibm-job.open')", what="the job")
    check(ide.js("window.__ibm.lastBody.mitigation.fractional") is True, "the choice travels with the job")
    ide.click("[data-ibm-tab=run]")
    ide.wait("!!document.getElementById('ibm-fractional')", what="the choice again")
    ide.click("#ibm-fractional")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('2 two-qubit gates')", what="the translation with cz only")
    check(ide.js("localStorage.getItem('qr2.ibm.fractional')") == "off", "the choice is remembered")
    ide.click("#ibm-fractional")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('rzz')", what="rzz again")
    ide.click("#ibm-close")


@test
def ibm_sweep_in_one_job(ide):
    ide.open("02_bell_and_spooky_collapse")
    set_source(ide, "param theta = 0.5;\nqreg q[2];\ncreg c[2];\nry(theta) q[0];\ncnot q[0], q[1];\nmeasure q -> c;\n")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-sweep').hidden", what="the sweep row for a program with a param")
    check("now theta = 0.5" in ide.text("#ibm-sweep-note"), ide.text("#ibm-sweep-note"))
    ide.click("#ibm-sweep-on")
    ide.js("{ const v = document.getElementById('ibm-sweep-values'); v.value = '0:pi:5'; v.dispatchEvent(new Event('input')) }")
    check("5 values in one job: 0, 0.7854, 1.571" in ide.text("#ibm-sweep-note"), ide.text("#ibm-sweep-note"))
    ide.js("{ const v = document.getElementById('ibm-sweep-values'); v.value = '0, x'; v.dispatchEvent(new Event('input')) }")
    check("numbers separated by commas" in ide.text("#ibm-sweep-note"), ide.text("#ibm-sweep-note"))
    ide.js("{ const v = document.getElementById('ibm-sweep-values'); v.value = '0, pi/2, pi'; v.dispatchEvent(new Event('input')) }")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip')?.textContent === 'Completed' && !!document.querySelector('.ibm-job.open .ibm-chart circle')", timeout=15, what="the swept job with device points")
    sent = ide.js("window.__ibm.lastBody.sweep")
    check(sent["name"] == "theta" and len(sent["values"]) == 3 and abs(sent["values"][2] - 3.14159265) < 1e-6, str(sent))
    body = ide.text(".ibm-job.open")
    check("theta at 3 values" in body and "3 values in one job" in body, body[:300])
    check(ide.js("document.querySelectorAll('.ibm-job.open .ibm-values tbody tr').length") == 3, "one row per value")
    check(ide.js("document.querySelectorAll('.ibm-job.open .ibm-chart circle.device').length") == 3, "one device point per value")
    # Another outcome to follow.
    ide.js("{ const s = document.querySelector('.ibm-job.open [data-pick]'); s.value = '11'; s.dispatchEvent(new Event('change')) }")
    check(ide.js("document.querySelector('.ibm-job.open [data-pick]').value") == "11", "the chart follows the chosen outcome")
    check("100.0" in ide.text(".ibm-job.open .ibm-values"), ide.text(".ibm-job.open .ibm-values"))
    # Expectation values along the sweep.
    ide.click("[data-ibm-tab=run]")
    ide.click("[data-kind=estimator]")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button for values")
    ide.js("document.getElementById('ibm-observables').value = 'ZZ\\nIZ'")
    ide.click("#ibm-local")
    ide.wait("!!document.querySelector('.ibm-job.open .ibm-chart')", what="the curve of values")
    check("Observable" in ide.text(".ibm-job.open .ibm-sweep-head"), ide.text(".ibm-job.open .ibm-sweep-head"))
    ide.click("[data-ibm-tab=run]")
    ide.click("[data-kind=sampler]")
    ide.click("#ibm-sweep-on")
    ide.click("#ibm-close")


@test
def ibm_jobs_made_elsewhere(ide):
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-main').hidden", what="the IBM dialog")
    ide.click("[data-ibm-tab=jobs]")
    ide.wait("!document.getElementById('ibm-remote-open').hidden", what="the Jobs at IBM button")
    ide.click("#ibm-remote-open")
    ide.wait("!!document.querySelector('[data-import=\"qiskit-job-1\"]')", what="the jobs at IBM")
    box = ide.text("#ibm-remote")
    check("not readable" in box and "Jobs made with Qiskit" in box, box[:400])
    ide.click("[data-import=\"qiskit-job-1\"]")
    ide.wait("document.querySelector('.ibm-job.open .ibm-job-title')?.textContent === 'Sampler job made elsewhere'", what="the job brought in, open")
    body = ide.text(".ibm-job.open")
    check("98.2" in body and "Made outside oxid-qr2" in body and "simulated here from its circuit" in body, body[:500])
    check("layer" not in ide.text(".ibm-job.open .ibm-job-foot"), ide.text(".ibm-job.open .ibm-job-foot"))
    check("in the list" in ide.text("#ibm-remote"), "marked as brought in")
    # One that cannot be read says why.
    ide.click("[data-import=\"qiskit-job-2\"]")
    ide.wait("(document.getElementById('ibm-error')?.textContent || '').includes('observables')", what="the reason it cannot be brought in")
    ide.click("#ibm-remote-close")
    check(ide.js("document.getElementById('ibm-remote').hidden"), "the list closes")
    ide.js("window.__ibm.jobs = window.__ibm.jobs.filter((j) => j.id !== 'qiskit-job-1')")
    ide.click("#ibm-close")


@test
def a_cancelled_job_is_followed_until_it_ends(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.jobs.unshift({ id: 'slow', title: 'A slow one', backend: 'ibm_example', created: new Date().toISOString(), shots: 100, status: 'Queued', final: false, qubits: 2, physical: [0, 1], two_qubit_gates: 1, two_qubit_depth: 1, rows: [], mitigation: [] })")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-main').hidden", what="the IBM dialog")
    ide.click("[data-ibm-tab=jobs]")
    ide.wait("!!document.querySelector('[data-job=slow]')", what="the job in the list")
    ide.click("[data-job=slow]")
    ide.click(".ibm-job.open [data-cancel=slow]")
    chip = "document.querySelector('.ibm-job.open .ibm-chip')?.textContent"
    ide.wait(f"{chip} === 'Cancelling'", what="the request to cancel")
    check("IBM was asked to cancel it" in ide.text(".ibm-job.open") and not ide.js("!!document.querySelector('.ibm-job.open [data-cancel]')"), ide.text(".ibm-job.open")[:300])
    ide.wait(f"{chip} === 'Cancelled'", timeout=15, what="IBM saying how it ended")
    ide.js("window.__ibm.jobs = window.__ibm.jobs.filter((j) => j.id !== 'slow')")
    ide.click("#ibm-close")


FORM_PROGRAM = """param theta = 1.0;
qreg q[1];
creg c[1];
ry(theta) q[0];
measure q -> c;
ui t = html \"\"\"
<p>test form</p>
<script>
qr2.on('remote_result', (m) => qr2.log('remote_result ' + m.source.kind + ' ' + m.shots));
qr2.setParams({ theta: 2 });
qr2.shots(10).then((b) => qr2.log('shots ' + (b.source ? b.source.kind + ' ' + b.source.backend : 'local') + ' ' + b.results.reduce((s, r) => s + r.count, 0)));
</script>
\"\"\";
"""

def remote_log(ide):
    return ide.js("[...document.querySelectorAll('#log .entry')].filter((e) => e.textContent.includes('(remote)')).map((e) => e.textContent).join(' | ')")

@test
def remote_dialog_shows_the_programs_form(ide):
    ide.open("02_bell_and_spooky_collapse")
    set_source(ide, FORM_PROGRAM)
    ide.wait("document.querySelectorAll('#ui-host iframe').length === 1", what="the program's form in its panel")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-form').hidden && !!document.querySelector('#ibm-form iframe')", what="the form inside the dialog")
    ide.wait("document.querySelector('#ibm-form .rf-data').textContent.includes('theta = 2')", what="the form's data, as it will be sent")
    state = ide.text("#ibm-form .rf-state")
    check("Works on a device" in state, state)
    ide.wait("document.querySelector('#ibm-form .rf-state').textContent.includes('asks for 10 runs with theta = 2')", what="what the form waits for")
    # Simulated here: the form gets the local model's samples, shaped like a local `shots`.
    ide.wait("!document.getElementById('ibm-local').disabled", what="the Simulate button")
    ide.click("#ibm-local")
    ide.wait("!!document.querySelector('[data-ibm-tab=run].active')", what="the Run tab kept in view")
    ide.wait("document.querySelector('#log').textContent.includes('shots model ibm_example_a 10')", what="the result back in the form")
    check("got 10 runs from job" in ide.text("#ibm-form .rf-state"), ide.text("#ibm-form .rf-state"))
    check("remote_result model 1024" in remote_log(ide), remote_log(ide))
    # On the device: the job ends at its first check, and the whole result goes to the form.
    ide.click("#ibm-send")
    ide.wait("document.querySelector('#log').textContent.includes('remote_result device')", timeout=15, what="the device's result in the form")
    sent = ide.js("window.__ibm.lastBody")
    check(sent["params"].get("theta") == 2 and not sent["local"], str(sent)[:200])
    # What cannot go to a device is said before sending.
    for source, words in [
        ("qr2.step();", "cannot work with a device"),
        ("for (const t of [1, 2]) { qr2.setParams({ theta: t }); await qr2.shots(5); }", "Several jobs"),
        ("qr2.call('gcd', 4, 6);", "Nothing to send from the form"),
    ]:
        ide.click("#ibm-close")
        set_source(ide, FORM_PROGRAM.split("<script>")[0] + "<script>(async () => { " + source + " })();</script>\n\"\"\";\n")
        ide.wait("!!window.qr2ide.app.panels[0]?.html.includes(%s)" % json.dumps(source[:12]), what="the new form")
        ide.click("#btn-ibm")
        ide.wait("document.querySelector('#ibm-form .rf-state').textContent.includes(%s)" % json.dumps(words), what=words)
    # A declaration in the form wins, with its reason.
    ide.click("#ibm-close")
    set_source(ide, FORM_PROGRAM.replace("<p>test form</p>", '<meta name="qr2-hardware" content="jobs: one job per angle.">'))
    ide.wait("!!window.qr2ide.app.panels[0]?.html.includes('qr2-hardware')", what="the declared form")
    ide.click("#btn-ibm")
    ide.wait("document.querySelector('#ibm-form .rf-state').textContent.includes('one job per angle')", what="the declared reason")
    # IonQ has the same step.
    ide.click("#remote-tabs [data-provider=ionq]")
    ide.wait("!document.getElementById('ionq-form').hidden && !!document.querySelector('#ionq-form iframe')", what="the form in IonQ's side")
    ide.click("#remote-tabs [data-provider=ibm]")
    ide.click("#ibm-close")


@test
def remote_dialog_without_a_form_shows_the_parameters(ide):
    ide.open("08_hello_form")
    set_source(ide, "param theta = 0.5;\nqreg q[1];\ncreg c[1];\nry(theta) q[0];\nmeasure q -> c;\n")
    ide.wait("document.querySelectorAll('#ui-host iframe').length === 0", what="no form")
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-form [data-param=theta]')", what="the parameter, editable")
    ide.js("{ const i = document.querySelector('#ibm-form [data-param=theta]'); i.value = '1.25'; i.dispatchEvent(new Event('change')); }")
    ide.wait("window.__ibm.lastPrepare?.params?.theta === 1.25", what="the translation with the new value")
    check(not ide.js("document.querySelector('#ibm-form iframe')"), "no frame without a form")
    ide.click("#ibm-close")


@test
def a_translation_warns_shows_progress_and_can_be_cancelled(ide):
    prep = lambda: ide.text("#ibm-prep")
    ide.open("11_rsa_vault")
    ide.js("window.__ibm.translate = true")
    # Shor for a 14-bit key: it asks before spending the time.
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-prep .tr-held')", timeout=3, what="the warning, at once")
    check("the answer would be noise" in prep() and "The useful limit is around 2,200" in prep(), prep())
    check(ide.js("document.getElementById('ibm-send').disabled && document.getElementById('ibm-local').disabled"), "nothing to send yet")
    # On purpose: with its progress in sight, and cancelled halfway.
    ide.click("#ibm-prep [data-tr=anyway]")
    ide.wait("/variant|native circuit|small gates/.test(document.querySelector('#ibm-prep .tr-stage')?.textContent || '') && parseFloat(document.querySelector('#ibm-prep .tr-bar i').style.width) > 0", what="the stage and how far it is")
    ide.click("#ibm-prep [data-tr=cancel]")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('was stopped')", timeout=5, what="the end of the translation")
    ide.click("#ibm-prep [data-tr=again]")
    ide.wait("!!document.querySelector('#ibm-prep .tr-working')", what="the translation again, without asking")
    # Closing the dialog stops it, and the next time it asks again.
    ide.click("#ibm-close")
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-prep .tr-held')", what="the warning again")
    # A key that does not fit in memory: explained, and there is no way round it.
    ide.click("#ibm-close")
    ide.js("window.qr2ide.app.params = { N: 3734001, a: 2 }")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('Too large to translate')", timeout=3, what="the refusal, at once")
    check("memory of this computer" in prep() and not ide.js("document.querySelector('#ibm-prep [data-tr=anyway]')"), prep())
    check("N = 3734001" in ide.text("#ibm-form .rf-data"), "whole numbers are shown whole: " + ide.text("#ibm-form .rf-data"))
    # Small programs: straight through, with a warning if their answer is noise.
    ide.click("#ibm-close")
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.translate = true")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('two-qubit gate') && !document.getElementById('ibm-send').disabled", what="a small program, as always")
    check("noise" not in prep(), prep())
    ide.click("#ibm-close")
    ide.open("07_shor_n15_pure_gates")
    ide.js("window.__ibm.translate = true")
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-prep .tr-noise')", what="translated, with a warning")
    check(not ide.js("document.getElementById('ibm-local').disabled"), "it can still be simulated")
    ide.click("#ibm-close")
    ide.js("window.__ibm.translate = false")


@test
def a_form_hears_that_its_program_is_too_large_for_the_device(ide):
    ide.open("08_hello_form")
    ide.js("window.__ibm.translate = true")
    # The test form asks for a compilation and writes down what it is told.
    set_source(ide, """param n = 30000;
qreg q[2]; creg c[1];
for i in 0..n { cnot q[0], q[1]; h q[1]; }
measure q[0] -> c[0];
ui t = html \"\"\"
<p id="out">asking</p>
<script>qr2.compile().then(() => 'compiled', (e) => e.message || String(e)).then((t) => qr2.log('form was told: ' + t));</script>
\"\"\";
""")
    ide.wait("window.qr2ide.app.panels[0]?.html.includes('form was told')", what="the test form")
    ide.wait("document.getElementById('log').textContent.includes('form was told: compiled')", what="the form in its panel, which only simulates")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('log').textContent.includes('form was told: About 30,000 two-qubit gates: on this device the answer would be noise')", what="the warning, told to the form")
    ide.click("#ibm-close")


@test
def lessons_that_fit_no_device_are_marked(ide):
    marks = lambda entry: ide.js(f"(document.dispatchEvent(new KeyboardEvent('keydown', {{key: 'o', ctrlKey: true}})), [...document.querySelectorAll('.pick-card[data-entry=\"{entry}\"] .pick-mark:not(.now, .done)')].map(m => m.textContent).join())")
    ide.open("06b_clifford_200_qubits")
    check(marks("06b_clifford_200_qubits") == "Simulator only" and ide.text("#st-devices") == "simulator only", marks("06b_clifford_200_qubits"))
    ide.click("#btn-pick-close")
    check("200 qubits" in ide.js("document.getElementById('st-devices').title"), "the mark says why")
    ide.click("#btn-ibm")
    check(ide.text("#ibm-program") == "6b · Clifford: 200 qubits in a tableau", "the mark is not part of the name of a job")
    ide.click("#ibm-close")
    ide.open("11_rsa_vault")
    check(marks("11_rsa_vault") == "Form,IBM" and ide.text("#st-devices") == "not on IonQ", marks("11_rsa_vault"))
    ide.click("#btn-pick-close")
    ide.open("02_bell_and_spooky_collapse")
    check(ide.js("document.getElementById('st-devices').hidden") and marks("02_bell_and_spooky_collapse") == "IBM,IonQ", "nothing to say of a lesson that fits everywhere")
    ide.click("#btn-pick-close")


@test
def ibm_measures_programs_that_measure_nothing(ide):
    ide.open("02_bell_and_spooky_collapse")
    set_source(ide, "qreg q[1];\nh q[0];\n")
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-prep .remote-rewrites')", what="the rewrite")
    check("measured at the end" in ide.text("#ibm-prep .remote-rewrites"), ide.text("#ibm-prep"))
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    # What cannot be written out keeps Run disabled, and says why.
    set_source(ide, "qreg q[1];\ncreg c[1];\nint ones = 0;\n")
    ide.click("#ibm-close")
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-prep .ibm-warn')", what="the explanation")
    check("too many to write" in ide.text("#ibm-prep"), ide.text("#ibm-prep"))
    check(ide.js("document.getElementById('ibm-send').disabled"), "Run must stay disabled when the program cannot be sent")


@test
def usable_without_a_mouse_or_without_seeing_the_drawings(ide):
    ide.open("02_bell_and_spooky_collapse")
    # Every control has a name a screen reader can say.
    unnamed = ide.js(r"""(() => {
      const name = e => (e.getAttribute('aria-label') || (e.labels && e.labels[0] && e.labels[0].textContent) || (e.matches('button, a, [role]') ? e.textContent : '') || '').trim();
      return [...document.querySelectorAll('button, select, input, textarea, a[href], [role=button], [role=tab]')].filter(e => !/[A-Za-z]{2}/.test(name(e))).map(e => e.id || e.className || e.tagName).join(', ');
    })()""")
    check(unnamed == "", f"controls without an accessible name: {unnamed}")
    # The drawings are described in text, and the text follows the program.
    ide.wait("(document.getElementById('cv-qubits').getAttribute('aria-label') || '').includes('alice[0] is 0')", what="the description of the qubits")
    check(ide.js("document.getElementById('cv-qubits').getAttribute('role')") == "img", "the qubit drawing should be exposed as an image")
    ide.click("#btn-next")
    ide.wait("window.qr2ide.app.frame.pc > 0 && document.getElementById('st-state').dataset.state === 'paused'", what="the first breakpoint")
    ide.click("#btn-next")
    ide.wait("document.getElementById('cv-qubits').getAttribute('aria-label').includes('alice[0] has a 50% chance of 1')", what="the description after the Hadamard")
    check("Circuit diagram" in ide.js("document.getElementById('cv-circ').getAttribute('aria-label')"), "the circuit should have a description")
    # A qubit can be measured by hand from the keyboard (same as clicking it).
    ide.key("k", "KeyK", modifiers=4 if sys.platform == "darwin" else 2, vk=75)
    ide.wait("!document.getElementById('palette').hidden", what="the command palette")
    ide.js("const i = document.getElementById('palette-input'); i.value = 'measure by hand alice'; i.dispatchEvent(new Event('input'))")
    check(ide.js("document.querySelectorAll('#palette-list button').length") == 1, "the palette should offer to measure alice[0] by hand")
    ide.key("Enter", vk=13)
    ide.wait("/alice\\[0\\] is [01]/.test(document.getElementById('cv-qubits').getAttribute('aria-label'))", what="alice[0] collapsed from the keyboard")
    # Dialogs: focus goes in, Tab stays in, Escape closes and focus returns.
    ide.js("document.getElementById('btn-help').focus()")
    ide.click("#btn-help")
    ide.wait("!document.getElementById('help').hidden && document.getElementById('help').contains(document.activeElement)", what="focus inside Help")
    check(ide.js("document.querySelector('#help [role=dialog]').getAttribute('aria-modal')") == "true", "Help should be a modal dialog")
    for _ in range(40):
        ide.key("Tab", vk=9)
    check(ide.js("document.getElementById('help').contains(document.activeElement)"), "Tab must not leave an open dialog")
    ide.key("Tab", vk=9, modifiers=8)
    check(ide.js("document.getElementById('help').contains(document.activeElement)"), "Shift+Tab must not leave an open dialog")
    ide.key("Escape", vk=27)
    ide.wait("document.getElementById('help').hidden && document.activeElement.id === 'btn-help'", what="focus back on the Help button")
    # A compile error is announced once the person stops typing; so is the recovery.
    set_source(ide, "qreg q[2];\ncnto q[0], q[1];\n")
    compile_now(ide)
    ide.wait("document.getElementById('announcer').textContent.includes('cnot')", what="the announced compile error")
    check(ide.js("document.getElementById('announcer').getAttribute('aria-live')") == "polite", "announcements should not interrupt")
    set_source(ide, "qreg q[2];\ncnot q[0], q[1];\n")
    compile_now(ide)
    ide.wait("document.getElementById('announcer').textContent.includes('compiles again')", what="the announced recovery")


@test
def panels_close_and_come_back_from_the_bar_below(ide):
    ide.resize(1440, 900)
    try:
        ide.open("02_bell_and_spooky_collapse", mode="lab")
        ide.js("Dock.reset()")
        width = lambda p: ide.rect(f"[data-panel={p}]")[2]
        chips = lambda: ide.js("[...document.querySelectorAll('#panels-closed button')].map(b => b.textContent)")
        check(chips() == [], f"nothing is closed yet: {chips()}")
        height = ide.rect("[data-panel=qubits]")[3]
        ide.click("[data-panel=circuit] .btn-close")
        check(width("circuit") == 0 and ide.rect("[data-panel=qubits]")[3] > height + 100, "the room of a closed panel goes to its neighbour")
        check(ide.js("document.activeElement.id") == "btn-panels", "the keyboard goes on from the Panels button")
        # Alone in the centre, a panel of little weight still fills it.
        ide.click("#panels-closed button")
        ide.click("[data-panel=qubits] .btn-close")
        ide.click("[data-panel=output] .btn-close")
        check(ide.rect("[data-panel=circuit]")[3] > 700, "the only panel of the centre fills it")
        ide.click("[data-panel=circuit] .btn-close")
        check(width("editor") > 1400, "the editor alone takes the whole width")
        ide.click("[data-panel=editor] .btn-close")
        check(ide.rect(".dock-blank")[2] > 0 and len(chips()) == 4, f"with everything closed there is a way back: {chips()}")
        # It is remembered, and the menu brings each one back.
        ide.open("02_bell_and_spooky_collapse")
        check(width("editor") == 0, "closed panels stay closed after reloading")
        ide.click("#btn-panels")
        ide.js("[...document.querySelectorAll('#panels-list button')].find(b => b.textContent === 'Editor').click()")
        check(width("editor") > 1400 and ide.js("document.querySelector('#panels-list [aria-checked=true]').textContent") == "Editor", "the menu opens the editor again")
        ide.click(".topbar")
        check(ide.js("document.getElementById('panels-list').hidden"), "a click elsewhere closes the menu")
        ide.js("Dock.openAll()")
        # Maximized, a panel leaves both bars in view.
        ide.click("[data-panel=circuit] .btn-max")
        top, bottom = ide.rect("[data-panel=circuit]")[1], sum(ide.rect("[data-panel=circuit]")[1::2])
        check(top >= ide.rect(".topbar")[3] - 1 and bottom <= ide.rect(".statusbar")[1] + 1, "a maximized panel must not cover the bars")
        ide.key("Escape", vk=27)
        # The bar on top is a single row, however wide the window is.
        for w in (1000, 1200, 1728):
            ide.resize(w, 900)
            check(ide.rect(".topbar")[3] < 50, f"at {w} the top bar takes {ide.rect('.topbar')[3]} px")
        ide.js("Dock.reset()")
    finally:
        ide.resize(1600, 1000)


@test
def fits_small_windows_and_phones(ide):
    inside = """(() => { const W = innerWidth; return [...document.querySelectorAll('header *, .panel-head *, #ibm:not([hidden]) .help-box *')].filter(e => { const r = e.getBoundingClientRect(); return r.width && (r.right > W + 1 || r.left < -1); }).map(e => e.id || e.className || e.tagName).join(', '); })()"""
    try:
        # A small laptop window: everything fits without scrolling the page.
        ide.resize(1024, 700)
        ide.open("02_bell_and_spooky_collapse")
        check(ide.js("document.documentElement.scrollHeight <= innerHeight && document.documentElement.scrollWidth <= innerWidth"), "at 1024×700 the page should not scroll")
        check(ide.js(inside) == "", f"at 1024×700 these fall off the window: {ide.js(inside)}")
        # A phone: one column, nothing wider than the screen, the qubits before the editor.
        ide.resize(390, 800)
        ide.open("02_bell_and_spooky_collapse")
        ide.wait("document.querySelector('.zone[data-zone=center]').parentElement.firstElementChild.dataset.zone === 'center'", what="the single-column layout")
        check(ide.js("document.documentElement.scrollWidth") <= 390, "on a phone the page must not scroll sideways")
        check(ide.js(inside) == "", f"on a phone these fall off the screen: {ide.js(inside)}")
        qubits, editor = ide.rect("[data-panel=qubits]")[1], ide.rect("[data-panel=editor]")[1]
        check(qubits < editor and qubits < 400, f"the qubits should come first and be visible without scrolling (qubits at {qubits}, editor at {editor})")
        # The run controls stay on screen while reading further down.
        ide.js("scrollTo(0, 600)")
        ide.wait("scrollY > 150", what="the page to scroll")
        top = ide.rect("#btn-run")[1]
        check(0 <= top < 200, f"the Run button should stay in view after scrolling (at {top})")
        # Dialogs use the whole screen and nothing in them is cut off.
        ide.click("#btn-ibm")
        ide.wait("!document.getElementById('ibm-send').disabled", what="the IBM dialog")
        check(ide.js(inside) == "", f"in the IBM dialog these fall off the screen: {ide.js(inside)}")
        check(ide.rect("#ibm .help-box")[2] >= 388, "on a phone a dialog should use the full width")
        ide.key("Escape", vk=27)
    finally:
        ide.resize(1600, 1000)


@test
def loading_empty_and_offline_states(ide):
    ide.open("02_bell_and_spooky_collapse", mode="lab")
    # An empty log says what will appear in it.
    ide.click("#btn-log-clear")
    hint = ide.js("getComputedStyle(document.getElementById('log'), '::before').content")
    check("Nothing logged yet" in hint, f"an empty log should explain itself: {hint}")
    # While IBM answers, the device list shows placeholders, not a blank box.
    ide.js("window.__ibm.delay = 700")
    ide.click("#btn-ibm")
    ide.wait("document.querySelectorAll('#ibm-devices .ibm-skeleton').length === 2", what="the placeholders while devices load")
    check(ide.js("document.getElementById('ibm-devices').getAttribute('aria-busy')") == "true", "the list should be marked busy while loading")
    check(ide.js("document.getElementById('ibm-send').disabled"), "Run must stay disabled until a device is chosen")
    ide.wait("document.querySelectorAll('.ibm-device[data-device]').length === 3", what="the devices")
    ide.js("window.__ibm.delay = 0")
    ide.key("Escape", vk=27)
    # IBM fails: the reason and a way to try again.
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.devicesError = 'IBM Quantum is having trouble right now.'")
    ide.click("#btn-ibm")
    ide.wait("!!document.getElementById('ibm-retry')", what="the Try again button")
    check("having trouble" in ide.text("#ibm-devices"), "a failed load should say why")
    ide.js("window.__ibm.devicesError = ''")
    ide.click("#ibm-retry")
    ide.wait("document.querySelectorAll('.ibm-device[data-device]').length === 3", what="the devices after trying again")
    ide.key("Escape", vk=27)
    # An instance without devices, and an empty job list, explain what to do.
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.noDevices = true")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('ibm-devices').textContent.includes('No devices in this instance')", what="the no-devices message")
    ide.click("[data-ibm-tab=jobs]")
    ide.wait("document.getElementById('ibm-joblist').textContent.includes('No jobs yet')", what="the empty job list")
    ide.js("window.__ibm.noDevices = false")
    ide.key("Escape", vk=27)
    # The simulator goes away: a notice appears and the run controls switch off; both recover.
    ide.js("window.__first = window.qr2ide.app.ws; window.__first.close()")
    check(ide.js("document.getElementById('offline').hidden"), "a short cut should not flash a notice")
    # `close` takes a moment: only a different socket means that it reconnected.
    ide.wait("window.qr2ide.app.ws && window.qr2ide.app.ws !== window.__first && document.getElementById('st-state').dataset.state !== 'off' && document.getElementById('offline').hidden && !document.getElementById('btn-run').disabled", what="the reconnection")
    ide.js("window.__realWS = window.WebSocket; window.WebSocket = function () { const w = { close() {} }; setTimeout(() => w.onclose && w.onclose(), 30); return w; }; window.qr2ide.app.ws.close()")
    ide.wait("!document.getElementById('offline').hidden", what="the lost-connection notice")
    check("Trying again" in ide.text("#offline-text"), "the notice should say it keeps trying")
    check(ide.js("document.getElementById('btn-run').disabled"), "the run controls should be off while disconnected")
    ide.js("window.WebSocket = window.__realWS")
    ide.wait("document.getElementById('offline').hidden && !document.getElementById('btn-run').disabled", what="the notice to go away on reconnection")


@test
def lessons_lead_to_the_next_one(ide):
    def ticked():
        open_picker(ide)
        done = ide.js("!!document.querySelector('.pick-card[aria-current] .pick-mark.done')")
        ide.click("#btn-pick-close")
        return done
    ide.open("01_superposition_and_phase")
    check(ide.js("document.getElementById('next-lesson').hidden"), "the next-lesson strip should wait until the lesson has been run")
    ide.click("#btn-run")
    ide.wait("!document.getElementById('next-lesson').hidden", what="the next-lesson strip after the run")
    check("two qubits" in ide.text("#next-why"), f"the strip should say why the next lesson follows: {ide.text('#next-why')}")
    check(ide.text("#btn-next-lesson").startswith("Next: 2 · Bell"), f"the button should name lesson 2: {ide.text('#btn-next-lesson')}")
    check(ticked(), "a finished lesson should be ticked on its card")
    ide.click("#btn-next-lesson")
    ide.wait("window.qr2ide.app.entry === '02_bell_and_spooky_collapse' && !!window.qr2ide.app.compiled", what="lesson 2 to open")
    check(ide.js("document.getElementById('next-lesson').hidden"), "the strip should go away when a lesson opens")
    check(ide.js("location.hash") == "#02_bell_and_spooky_collapse", "the address should follow the lesson")
    # The tick survives a reload; the IBM dialog shows the title without it.
    ide.open("01_superposition_and_phase")
    check(ticked(), "the tick should be remembered")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('ibm-program').textContent.includes('Superposition')", what="the program title in the IBM dialog")
    check("✓" not in ide.text("#ibm-program"), "the tick is not part of the program's title")
    ide.key("Escape", vk=27)
    # The last lesson closes the tour and points to making a project.
    last = ide.js("window.qr2ide.app.examples[window.qr2ide.app.examples.length - 1].id")
    ide.open(last)
    ide.click("#btn-run")
    ide.wait("!document.getElementById('next-lesson').hidden", what="the closing strip on the last lesson")
    check(ide.text("#btn-next-lesson") == "New project…", "the last lesson should offer to start a project")
    # A project of one's own is not part of the tour.
    ide.js("fetch('/api/store/settings/lessonsDone', { method: 'DELETE' }).then(r => r.json())")


STORED = "fetch('/', { cache: 'no-store' }).then(r => r.text()).then(t => JSON.parse(new DOMParser().parseFromString(t, 'text/html').getElementById('store-data').textContent))"

def names(ide):
    return ide.js(f"{STORED}.then(d => Object.keys(d.projects).sort())")

def reopen(ide, target):
    """Loads the page again, as after closing the browser."""
    ide.call("Page.navigate", url=f"{ide.base}/?t={time.time()}#{target}")
    ide.wait("document.readyState === 'complete' && !!window.qr2ide && !!window.qr2ide.app.compiled", what="the page to start again")


@test
def projects_live_on_the_server(ide):
    ide.open("01_superposition_and_phase")
    new_project(ide, "kept")
    ide.wait("window.qr2ide.app.project === 'kept'", what="the new project")
    # A `</script>` in a program must not break the page that carries it.
    text = "qreg q[2];\n// </script><script>window.__broken = 1</script> \u27e8\u03c8|\nh q[0];\n"
    set_source(ide, text)
    ide.wait(f"{STORED}.then(d => (d.projects.kept.files[d.projects.kept.main] || '').includes('__broken'))", what="the edit to reach the server")
    ide.js("localStorage.clear()")
    reopen(ide, "p:kept")
    check(ide.js("document.getElementById('src').value") == text, "the project should come back exactly as it was written")
    check(not ide.js("window.__broken"), "text inside a project must never run as code of the page")


def only_projects(ide, *wanted):
    """Leaves on the server these projects and no other, whatever ran before."""
    ide.js("fetch('/api/store/projects', { method: 'DELETE' }).then(r => r.json())")
    for name in wanted:
        project = {"main": "a.qr2", "backend": "exact", "archived": False, "files": {"a.qr2": "qreg q[1]; h q[0];"}}
        ide.js(f"fetch('/api/store/projects/{name}', {{ method: 'PUT', headers: {{ 'content-type': 'application/json' }}, body: JSON.stringify({json.dumps(project)}) }}).then(r => r.json())")


@test
def browser_projects_of_older_versions_move_to_the_server(ide):
    ide.open("01_superposition_and_phase")
    only_projects(ide, "kept")
    old = {"kept": {"main": "a.qr2", "backend": "exact", "archived": False, "files": {"a.qr2": "qreg q[1]; x q[0];"}},
           "older": {"main": "b.qr2", "backend": "exact", "archived": False, "files": {"b.qr2": "qreg q[1]; h q[0];"}}}
    ide.js(f"localStorage.setItem('oxid-qr2.projects.v1', JSON.stringify({json.dumps(old)})); localStorage.setItem('oxid-qr2.mode', 'lab'); localStorage.setItem('oxid-qr2.lessons-done', '[]')")
    reopen(ide, "01_superposition_and_phase")
    ide.wait("Object.keys(localStorage).filter(k => k.startsWith('oxid-qr2.')).length === 0", what="the browser copy to be removed")
    check(names(ide) == ["kept", "kept_browser", "older"], f"nothing may be lost or overwritten: {names(ide)}")
    check(ide.js(f"{STORED}.then(d => d.projects.kept_browser.files['a.qr2'])") == "qreg q[1]; x q[0];", "the old project should arrive whole")


@test
def resets_go_back_to_the_server_content(ide):
    ide.open("01_superposition_and_phase")
    only_projects(ide, "one", "two")
    ide.open("01_superposition_and_phase")
    original = ide.js("document.getElementById('src').value")
    set_source(ide, "qreg q[1];\nx q[0];\n")
    ide.click("#btn-reload")
    ide.click("#ask-yes")
    ide.wait(f"document.getElementById('src').value === {json.dumps(original)}", what="the original lesson")
    # Settings go; projects stay.
    ide.click("[data-mode=lab]")
    ide.wait(f"{STORED}.then(d => d.settings.mode === 'lab')", what="the view mode on the server")
    before = names(ide)
    check(before == ["one", "two"], f"the projects to begin with: {before}")
    ide.js("window.__old = 1")
    ide.click("#btn-reset-settings")
    ide.click("#ask-yes")
    ide.wait("!window.__old && document.readyState === 'complete' && !!window.qr2ide && !!window.qr2ide.app.compiled", what="the page to start again")
    check(ide.js("document.body.dataset.mode") == "learn", "the view mode should be back to the default")
    check(names(ide) == before, "resetting the settings must not touch the projects")
    # Projects: refusing the question deletes nothing.
    ide.click("#btn-delete-all")
    check(ide.js("document.activeElement.id") == "ask-no", "Enter must not delete by accident")
    ide.click("#ask-no")
    time.sleep(0.3)
    check(names(ide) == before, "cancelling must delete nothing")
    ide.js("window.__old = 1")
    ide.click("#btn-delete-all")
    ide.click("#ask-yes")
    ide.wait("!window.__old && document.readyState === 'complete' && !!window.qr2ide && !!window.qr2ide.app.compiled", what="the page to start again")
    check(names(ide) == [], "every project should be gone")


@test
def unsaved_changes_are_retried(ide):
    ide.open("01_superposition_and_phase")
    ide.js("window.__fetch = window.fetch; window.fetch = (u, o) => (String(u).startsWith('/api/store') ? Promise.reject(new Error('down')) : window.__fetch(u, o))")
    new_project(ide, "retried")
    ide.wait("document.getElementById('log').textContent.includes('not stored yet')", what="the warning in the log")
    ide.js("window.fetch = window.__fetch")
    ide.wait(f"{STORED}.then(d => !!d.projects.retried)", what="the retry")
    ide.js("fetch('/api/store/projects', { method: 'DELETE' }).then(r => r.json())")


@test
def one_refused_change_does_not_hold_up_the_others(ide):
    ide.open("01_superposition_and_phase")
    only_projects(ide)
    ide.open("01_superposition_and_phase")
    ide.js("window.__fetch = window.fetch; window.fetch = (u, o) => (String(u).includes('/projects/too_big') ? Promise.resolve(new Response('', { status: 413 })) : window.__fetch(u, o))")
    new_project(ide, "too_big")
    ide.wait("document.getElementById('log').textContent.includes('larger than 16 MB')", what="the reason in the log")
    new_project(ide, "small")
    ide.wait(f"{STORED}.then(d => !!d.projects.small)", what="the other project on the server")
    check(names(ide) == ["small"], f"only the accepted one is stored: {names(ide)}")
    ide.js("window.fetch = window.__fetch; fetch('/api/store/projects', { method: 'DELETE' }).then(r => r.json())")
    ide.js("window.onbeforeunload = null")


@test
def a_mistyped_address_still_opens_the_ide(ide):
    for address in ("%", "%E0%A4%A", "p:constructor", "e:nothing"):
        reopen(ide, address)
        check(ide.js("window.qr2ide.app.lesson") == ide.js("window.qr2ide.app.examples[0].id"), f"#{address} should open the first lesson")


@test
def exercises_are_graded_and_remembered(ide):
    verdict = lambda: ide.text("#ex-verdict")
    ide.open("e:102_plus")
    ids = entries(ide, "exercise")
    check(len(ids) == len(glob.glob(os.path.join(ROOT, "crates", "oxid-qr2d", "exercises", "*.qr2"))), f"{len(ids)} exercises in the picker")
    check("same probability" in ide.text("#ex-task"), "the task should be on screen")
    ide.click("#btn-ex-hint")
    check(ide.js("document.querySelectorAll('#ex-hints li').length") == 1, "one hint at a time")
    set_source(ide, "qreg q[1];\nx q[0];\nh q[0];")
    ide.click("#btn-ex-check")
    ide.wait("document.getElementById('ex-verdict').textContent.includes('Not yet')", what="the verdict")
    check("0.707|0> − 0.707|1>" in verdict(), verdict())
    set_source(ide, "qreg q[1];\nhh q[0];")
    ide.click("#btn-ex-check")
    ide.wait("document.getElementById('ex-verdict').textContent.includes('compile')", what="the compile error")
    check(ide.js("!!document.querySelector('#hl .ln.error')"), "the wrong line should be marked")
    set_source(ide, "qreg q[1];\nh q[0];")
    ide.click("#btn-ex-check")
    ide.wait("document.getElementById('ex-verdict').classList.contains('ok')", what="the right answer")
    check(ide.js("(() => { const r = document.getElementById('btn-ex-next').getBoundingClientRect(), e = document.elementFromPoint(r.x + 5, r.y + 5); return e?.id })()") == "btn-ex-next", "the next exercise should be in view")
    ide.click("#btn-ex-next")
    ide.wait("window.qr2ide.app.exercise === '103_minus'", what="the next exercise")
    # The answer is stored on the server, and a lesson closes the exercise.
    ide.wait(f"{STORED}.then(d => d.exercises['102_plus'].done && d.exercises['102_plus'].source.includes('h q[0]'))", what="the stored answer")
    ide.open("01_superposition_and_phase")
    check(ide.js("document.getElementById('exercise').hidden && window.qr2ide.app.exercise === null"), "a lesson should close the exercise")
    ide.open("e:102_plus")
    check(ide.js("document.getElementById('src').value") == "qreg q[1];\nh q[0];", "the answer should come back")
    check("✓" in ide.text("#ex-title"), "it should be marked as solved")


# ── The assistant, against a provider that runs in this process (fake_model.py) ──

def ai_api(ide, path, body):
    return ide.js(f"fetch('/api/ai/{path}', {{ method: 'POST', headers: {{ 'content-type': 'application/json' }}, body: JSON.stringify({json.dumps(body)}) }}).then(r => r.json())")

def ask(ide, text, wait=True):
    ide.js(f"(() => {{ const i = document.getElementById('ai-input'); i.focus(); i.value = {json.dumps(text)}; i.dispatchEvent(new Event('input')); }})()")
    ide.click("#ai-send")
    if wait:
        ide.wait("document.getElementById('ai-stop').hidden", what=f"the answer to “{text}”")

def with_assistant(ide, fake, lesson="02_bell_and_spooky_collapse", provider="ollama", base=None):
    """Connects the server to the fake provider and opens a lesson with an empty chat."""
    ide.open(lesson)
    reply = ai_api(ide, "configure", {"provider": provider, "base_url": base or fake.url, "model": "example-large"})
    check(reply["ok"], f"configure: {reply}")
    ide.js("sessionStorage.clear()")
    ide.js("location.reload()")
    time.sleep(0.5)
    ide.wait("window.qr2ide?.app.compiled && document.getElementById('btn-ai').dataset.on === '1'", what="the connected assistant")
    if ide.js("document.getElementById('ai').hidden"):
        ide.click("#btn-ai")

def turned_off(ide):
    for provider in ("ollama", "openai", "anthropic"):
        ai_api(ide, "forget", {"provider": provider})
    ide.js("sessionStorage.clear()")
    if not ide.js("document.getElementById('ai').hidden"):
        ide.click("#ai-close")


@test
def assistant_connects_to_every_provider(ide):
    fake = FakeModel()
    key = "test-" + "k" * 20 + "wxyz"
    try:
        ide.open("01_superposition_and_phase")
        ide.click("#btn-ai")
        check("Connect a model" in ide.text("#ai-chat"), "without a provider the chat should offer to connect one")
        for provider, base in (("ollama", fake.url), ("openai", fake.url + "/v1"), ("anthropic", fake.url)):
            fake.requests.clear()
            ide.click("#ai-config")
            ide.click(f"[data-provider={provider}]")
            ide.js(f"""(() => {{ for (const [id, v] of [['ai-url', '{base}'], ['ai-key', '{key}']]) {{
                const e = document.getElementById(id); e.value = v; e.dispatchEvent(new Event('input')); e.dispatchEvent(new Event('change')); }} }})()""")
            ide.wait("document.getElementById('ai-models-note').textContent.startsWith('3 models')", what=f"the models of {provider}")
            ide.click("#ai-model")
            ide.wait("document.querySelectorAll('#ai-model-list button').length === 3", what="the list of models")
            ide.js("(() => { const e = document.getElementById('ai-model'); e.focus(); e.value = 'coder'; e.dispatchEvent(new Event('input')); })()")
            check(ide.js("document.querySelector('#ai-model-list button').textContent") == "example-coder", "typing should filter the models")
            ide.key("Enter", vk=13)
            ide.click("#ai-save")
            ide.wait("document.getElementById('ai-dialog').hidden && document.getElementById('ai-model-btn').textContent === 'example-coder'", what="the saved model")
            # The address and the key were typed at once: two requests, in any order.
            headers = [{k.lower(): v for k, v in r[1].items()} for r in fake.requests]
            check(any(h.get("x-api-key" if provider == "anthropic" else "authorization") in (key, f"Bearer {key}") for h in headers), f"{provider}: the key should reach the provider")
            fake.script = [{"text": "Hello from the model.", "tools": [("inspect_state", {})]}, {"text": "Everything is **fine**."}]
            ask(ide, "Is it fine?")
            check("Hello from the model." in ide.text("#ai-chat") and "Everything is fine." in ide.text("#ai-chat"), f"{provider}: {ide.text('#ai-chat')}")
            sent = fake.requests[-1][2]
            check("P(1)" in json.dumps(sent["messages"], ensure_ascii=False), f"{provider}: the tool result should go back to the model")
            check(sent["model"] == "example-coder", f"{provider}: model {sent['model']}")
            ide.click("#ai-new")
        # The page never gets a key back, and the file is private.
        status = ide.js("fetch('/api/ai/status').then(r => r.text())")
        check(key not in status and "wxyz" in status, "the status shows only the end of the key")
        stored = os.path.join(ide.tmp, "config", "ai.json")
        check(os.stat(stored).st_mode & 0o777 == 0o600, "the file with the keys must be private")
        # A key belongs to one server: another address does not inherit it.
        fake.requests.clear()
        ai_api(ide, "models", {"provider": "openai", "base_url": fake.url.replace("127.0.0.1", "localhost") + "/v1"})
        check("Authorization" not in fake.requests[-1][1], "the key must not follow to another address")
        # The model can be changed from the chat, with the list the provider gives.
        ide.click("#ai-model-btn")
        ide.wait("document.querySelectorAll('#ai-switch-list button').length === 3", what="the models in the chat")
        ide.js("[...document.querySelectorAll('#ai-switch-list button')].find(b => b.textContent === 'example-small').click()")
        ide.wait("document.getElementById('ai-switch').hidden && document.getElementById('ai-model-btn').textContent === 'example-small'", what="the changed model")
    finally:
        turned_off(ide)
        fake.close()


@test
def auto_chooses_the_simulator_alone_or_with_jev(ide):
    fake = FakeModel()
    key = "test-" + "j" * 20 + "wxyz"
    choice = lambda: ide.js("window.qr2ide.app.compiled?.auto && JSON.stringify(window.qr2ide.app.compiled.auto)") or ""
    questions = lambda: [r for r in fake.requests if r[0] == "/v1/systemone"]
    big = "qreg secret_name[24]; h secret_name[0]; t secret_name[0]; for i in 0..23 { cnot secret_name[i], secret_name[i + 1]; }"
    try:
        ide.open("02_bell_and_spooky_collapse")
        ide.js("(s => { s.value = 'auto'; s.dispatchEvent(new Event('change')); })(document.getElementById('sel-backend'))")
        ide.wait("window.qr2ide.app.compiled?.auto?.backend === 'exact'", what="the choice for a small program")
        check("Auto → CPU SoA" in ide.text("#auto-choice"), "the page should say what was chosen and why")
        set_source(ide, "qreg q[100]; h q[0]; for i in 0..99 { cnot q[i], q[i + 1]; }")
        compile_now(ide)
        ide.wait("window.qr2ide.app.compiled?.auto?.backend === 'clifford'", what="the choice for Clifford gates")
        set_source(ide, big)
        compile_now(ide)
        ide.wait("window.qr2ide.app.compiled?.auto?.backend === 'mps' && window.qr2ide.app.compiled.auto.by === 'rules'", what="the choice of the rules")
        # Now with Jev, which prefers another one.
        ide.click("#btn-ai")
        ide.click("#ai-config")
        ide.click("[data-provider=jev]")
        check("never its text" in ide.text("#ai-privacy"), "the dialog should say what Jev receives")
        ide.js(f"""(() => {{ for (const [id, v] of [['ai-url', '{fake.url}'], ['ai-key', '{key}'], ['ai-model', 'example-small']]) {{
            const e = document.getElementById(id); e.value = v; e.dispatchEvent(new Event('input')); e.dispatchEvent(new Event('change')); }} }})()""")
        ide.click("#ai-save")
        ide.wait("window.qr2ide.app.compiled?.auto?.by === 'jev' && window.qr2ide.app.compiled.auto.backend === 'exact'", what="the choice of Jev")
        check("chosen by Jev (90 %)" in ide.text("#auto-choice"), choice())
        path, headers, body = questions()[-1]
        check({k.lower(): v for k, v in headers.items()}["authorization"] == f"Bearer {key}" and body["model"] == "example-small", "the account of the settings should be used")
        check("secret_name" not in json.dumps(body) and body["state"]["qubits"] == 24, f"only numbers may leave the computer: {body['state']}")
        # The same question is not asked twice, and a small program asks nothing.
        asked = len(questions())
        set_source(ide, big + " // a comment")
        compile_now(ide)
        set_source(ide, "qreg q[2]; h q[0];")
        compile_now(ide)
        ide.wait("window.qr2ide.app.compiled?.auto?.by === 'rules'", what="the small program")
        check(len(questions()) == asked, "nothing new to ask")
        # Unsure: the rules decide, and it says so.
        fake.decision = ("exact", 0.5)
        set_source(ide, big.replace("[24]", "[25]"))
        compile_now(ide)
        ide.wait("window.qr2ide.app.compiled?.auto?.why.includes('not sure')", what="the unsure answer")
        check('"backend":"mps"' in choice(), choice())
        # Jev is no chat model: the assistant is still without one.
        status = ide.js("fetch('/api/ai/status').then(r => r.json()).then(r => JSON.stringify(r.value))")
        check(json.loads(status)["active"] is None and key not in status, status)
    finally:
        ide.js("fetch('/api/ai/forget', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ provider: 'jev' }) }).then(r => r.json())")
        fake.close()


@test
def assistant_edits_the_program_and_the_form(ide):
    fake = FakeModel()
    source = lambda: ide.js("window.qr2ide.app.docs[0].text")
    try:
        with_assistant(ide, fake)
        before = source()
        set_source(ide, before.replace("cnot alice", "cnto alice"))
        compile_now(ide)
        ide.wait("!document.getElementById('btn-ai-fix').hidden", what="the “Fix with AI” button")
        name = "02_bell_and_spooky_collapse.qr2"
        fake.script = [{"tools": [("edit_file", {"file": name, "old_text": "not there", "new_text": "x"})]},
                       {"tools": [("edit_file", {"file": name, "old_text": "cnto", "new_text": "cnot"})]}, {"text": "It was a typing mistake."}]
        ide.click("#btn-ai-fix")
        ide.wait("document.getElementById('ai-stop').hidden && !!document.querySelector('.ai-change')", what="the fix")
        check(source() == before, "the assistant should have fixed the program")
        first = fake.requests[0][2]["messages"]
        check("cnto" in first[1]["content"] and "✗ line" in first[1]["content"], "the program and the error should be attached")
        check("not in" in fake.requests[1][2]["messages"][-1]["content"], "a failed edit is explained to the model")
        check("compiles" in fake.requests[2][2]["messages"][-1]["content"], "the model should be told that it compiles")
        check(ide.js("document.querySelectorAll('.ai-diff .add').length + '/' + document.querySelectorAll('.ai-diff .del').length") == "1/1", "the difference is one line")
        ide.js("[...document.querySelectorAll('.ai-change button')].find(b => b.textContent === 'Undo').click()")
        check("cnto" in source(), "Undo should bring back the previous text")
        # A form: the file, the declaration, and what goes wrong in its script.
        set_source(ide, before)
        ide.click("#ai-new")
        html = "<button id=\"go\">Go</button><script>missing.call();</script>"
        fake.script = [{"tools": [("write_file", {"file": "dial.html", "content": html})]},
                       {"tools": [("edit_file", {"file": name, "old_text": "creg c[2];", "new_text": "creg c[2];\nui dial = html \"dial.html\";"})]},
                       {"tools": [("run_program", {"shots": 200})]}, {"text": "Your form is ready."}]
        ask(ide, "Make a form")
        results = [r[2]["messages"][-1]["content"] for r in fake.requests[-3:]]
        check("ui dial = html" in results[0], results[0])
        check("missing is not defined" in results[1], f"errors of the form should reach the model: {results[1]}")
        check("200 runs" in results[2] and "c = 3" in results[2], results[2])
        check(ide.js("window.qr2ide.app.panels.map(p => p.name).join()") == "dial", "the form should be on screen")
        ide.js("[...document.querySelectorAll('.ai-change button')].filter(b => b.textContent === 'Undo').reverse().forEach(b => b.click())")
        ide.wait("window.qr2ide.app.docs.length <= 2", what="undone changes")
        # The chat survives a reload; a new chat starts from nothing.
        ide.js("location.reload()")
        time.sleep(0.5)
        ide.wait("document.getElementById('ai-chat')?.textContent.includes('Your form is ready.')", what="the chat after a reload")
        ide.click("#ai-new")
        check("Your form is ready." not in ide.text("#ai-chat"), "New should empty the chat")
    finally:
        ide.collect_errors(); ide.errors.clear()      # the form above fails on purpose
        turned_off(ide)
        fake.close()


@test
def assistant_context_menu_stop_and_errors(ide):
    fake = FakeModel()
    chips = lambda: ide.js("[...document.querySelectorAll('.ai-chip')].map(c => c.firstChild.data).join(' ')")
    type_ = lambda t: ide.js(f"(() => {{ const i = document.getElementById('ai-input'); i.focus(); i.value = {json.dumps(t)}; i.selectionStart = i.value.length; i.dispatchEvent(new Event('input')); }})()")
    try:
        with_assistant(ide, fake)
        ide.wait("document.querySelectorAll('.ai-chip').length === 2", what="the default context")
        check(chips() == "@Code @Lesson", chips())
        type_("look at @qub")
        ide.wait("!document.getElementById('ai-at').hidden", what="the @ menu")
        ide.key("Enter", vk=13)
        check(chips() == "@Code @Lesson @Qubits" and ide.js("document.getElementById('ai-input').value") == "look at ", f"{chips()} / {ide.js('document.getElementById(`ai-input`).value')}")
        ide.js("document.querySelector('.ai-chip button').click()")
        fake.script = [{"text": "One."}, {"text": "Two."}]
        ask(ide, "first")
        said = fake.requests[-1][2]["messages"][-1]["content"]
        check('name="qubits"' in said and 'name="code"' not in said, f"only what is attached is sent: {said[:200]}")
        ask(ide, "second")
        said = fake.requests[-1][2]["messages"][-1]["content"]
        check("Unchanged since" in said and "qubits" not in said, f"what the model already has is not repeated: {said[:300]}")
        # An error of the provider is explained, and it can be tried again.
        fake.script = [{"status": 429, "error": "slow down"}, {"text": "Now it works."}]
        ask(ide, "third")
        check("slow down" in ide.text(".ai-error"), ide.text(".ai-error"))
        ide.js("document.querySelector('.ai-error button').click()")
        ide.wait("document.getElementById('ai-chat').textContent.includes('Now it works.')", what="the second attempt")
        check(sum(m["content"].endswith("third") for m in fake.requests[-1][2]["messages"]) == 1, "trying again must not repeat the question")
        # Stop hangs up on the provider.
        fake.delay, fake.script = 0.05, [{"text": "word " * 400}]
        ask(ide, "long", wait=False)
        ide.wait("document.getElementById('ai-chat').textContent.includes('word word')", what="the first words")
        ide.click("#ai-stop")
        ide.wait("document.getElementById('ai-chat').textContent.includes('Stopped.')", what="the stopped answer")
        end = time.time() + 5
        while not fake.hung_up and time.time() < end:
            time.sleep(0.05)
        check(fake.hung_up, "the provider should notice that nobody is listening")
        # A small model without tools still answers.
        fake.delay, fake.script = 0, [{"status": 400, "error": "example-large does not support tools"}, {"text": "Only words."}]
        ask(ide, "tools?")
        check("cannot use tools" in ide.text("#ai-chat") and "Only words." in ide.text("#ai-chat"), "a model without tools should still answer")
        check("tools" not in fake.requests[-1][2], "the second request goes without tools")
    finally:
        turned_off(ide)
        fake.close()


@test
def assistant_stays_in_the_program_it_was_asked_about(ide):
    fake = FakeModel()
    try:
        with_assistant(ide, fake)
        text = lambda: ide.js("document.getElementById('src').value")
        name = ide.js("window.qr2ide.app.docs[0].name")
        # Another lesson is opened while the model writes.
        fake.delay = 0.3
        fake.script = [{"text": "one two", "tools": [("write_file", {"file": name, "content": "qreg q[1]; // from the model"})]}, {"text": "Sorry."}]
        ask(ide, "change it", wait=False)
        ide.wait("document.getElementById('ai-chat').textContent.includes('one')", what="the first words")
        open_entry(ide, "01_superposition_and_phase")
        ide.wait("document.getElementById('ai-stop').hidden", what="the answer")
        fake.delay = 0
        check("from the model" not in text(), "the model must not write over another program")
        check("another program" in fake.requests[-1][2]["messages"][-1]["content"], "the model should be told why")
        fake.script = [{"tools": [("write_file", {"file": "other.qr2", "content": "qreg q[1]; // from the model"})]}, {"text": "Sorry."}]
        ask(ide, "again")
        check("from the model" not in text(), "an unknown file name is not the program")
        # The user writes between two edits: undoing the second keeps what they wrote.
        name = ide.js("window.qr2ide.app.docs[0].name")
        fake.script = [{"tools": [("write_file", {"file": name, "content": "qreg q[1];\n"})]}, {"text": "ok"}]
        ask(ide, "first")
        set_source(ide, "qreg q[1];\n// by hand\n")
        fake.script = [{"tools": [("write_file", {"file": name, "content": "qreg q[1];\n// by hand\nh q;\n"})]}, {"text": "ok"}]
        ask(ide, "second")
        undo = "[...document.querySelectorAll('.ai-change button')].filter(b => b.textContent === 'Undo').at(-1).click()"
        # Not from another program.
        open_entry(ide, "02_bell_and_spooky_collapse")
        ide.js(undo)
        check("Open it" in ide.text("#ask-text"), "undoing from another program should say where the change is")
        ide.click("#ask-yes")
        open_entry(ide, "01_superposition_and_phase")
        ide.js(undo)
        check(text() == "qreg q[1];\n// by hand\n", f"only the last change should be undone: {text()!r}")
        # Stop also stops the runs, and a new chat starts from nothing.
        fake.script = [{"tools": [("write_file", {"file": name, "content": "qreg q[12]; creg c[12]; for i in 0..60 { h q; measure q -> c; }"}), ("run_program", {"shots": 100000})]}, {"text": "late"}]
        ask(ide, "run it", wait=False)
        ide.wait("document.getElementById('st-state').textContent.includes('runs')", what="the runs")
        ide.click("#ai-new")
        ide.wait("!document.getElementById('st-state').textContent.includes('runs')", timeout=5, what="the end of the runs")
        fake.script = [{"text": "Hello."}]
        ask(ide, "hello")
        roles = [m["role"] for m in fake.requests[-1][2]["messages"] if m["role"] != "system"]
        check(roles == ["user"], f"the new conversation should be empty: {roles}")
    finally:
        turned_off(ide)
        fake.close()


@test
def answers_are_rendered_as_text_never_as_html(ide):
    ide.open("01_superposition_and_phase")
    render = lambda text: ide.js(f"import('/js/markdown.js').then(m => {{ const d = document.createElement('div'); d.append(m.markdown({json.dumps(text)})); return d.innerHTML; }})")
    for attack in ("<img src=x onerror=alert(1)>", "[x](javascript:alert(1))", "[x](data:text/html,hi)", "![x](https://evil.example/a.png)", "**<script>alert(1)</script>**", "| <b>a</b> |\n|---|\n| <i>b</i> |"):
        html = render(attack)
        check(not any(t in html for t in ("<img", "<script", "<b>", "<i>", 'href="javascript', 'href="data')), f"{attack} → {html}")
    check(render("| state | p |\n|---|---|\n| |00⟩ | 50% |").count("<td>") == 2, "a ket inside a table is not a cell border")
    check(render(r"\(\frac{|0\rangle + i|1\rangle}{\sqrt 2}\)") == "<p>(|0⟩ + i|1⟩)/√2</p>", render(r"\(\frac{|0\rangle + i|1\rangle}{\sqrt 2}\)"))
    check(render(r"$$\cos^2(\theta/2)$$") == "<p>cos²(θ/2)</p>", render(r"$$\cos^2(\theta/2)$$"))
    check(render("It costs $5 and `$x_1$` stays") == "<p>It costs $5 and <code>$x_1$</code> stays</p>", render("It costs $5 and `$x_1$` stays"))
    check(render("1. one\n   - inner\n2. two") == "<ol start=\"1\"><li>one<ul><li>inner</li></ul></li><li>two</li></ol>", render("1. one\n   - inner\n2. two"))
    check(render("a *b* **c** `d*e*`") == "<p>a <em>b</em> <strong>c</strong> <code>d*e*</code></p>", render("a *b* **c** `d*e*`"))
    # Whatever arrives, half-written included, it must finish quickly.
    ide.js("import('/js/markdown.js').then(m => { for (const t of ['*'.repeat(5000), '['.repeat(5000), '`'.repeat(4999), '|'.repeat(3000) + '\\n' + '|-'.repeat(1500), '> '.repeat(300), '- '.repeat(500), '\\\\frac{'.repeat(800)]) m.markdown(t); })")


def write(ide, text):
    ide.js(f"{{ const e = document.getElementById('src'); e.value = {json.dumps(text)}; e.dispatchEvent(new Event('input', {{ bubbles: true }})) }}")


@test
def what_is_edited_stays_where_it_was_edited(ide):
    bell, value = "02_bell_and_spooky_collapse", "document.getElementById('src').value"
    ide.open(bell)
    only_projects(ide)
    # The text of a project is never taken for a change to the last lesson.
    for name in ("proj_a", "proj_b"):
        new_project(ide, name)
        ide.wait(f"window.qr2ide.app.entry === 'p:{name}'", what="the new project")
        write(ide, f"qreg q[1];\n// text of {name}\nx q[0];\n")
    ide.click("#btn-delete")
    ide.click("#ask-yes")
    open_entry(ide, bell)
    check("LESSON 2" in ide.js(value) and "text of" not in ide.js(value), ide.js(value)[:120])
    # What was changed in a lesson survives opening a file.
    write(ide, "qreg q[1];\n// my edit\nx q[0];\n")
    ide.js("{ const d = new DataTransfer(); d.items.add(new File(['qreg q[1];'], 'f.qr2')); window.dispatchEvent(new DragEvent('drop', { dataTransfer: d, cancelable: true })) }")
    ide.wait("window.qr2ide.app.docs[0].name === 'f.qr2'", what="the file")
    open_entry(ide, bell)
    check("my edit" in ide.js(value), ide.js(value)[:80])
    # So does a form, and its changes can still be discarded.
    tab = "[...document.querySelectorAll('#doc-tabs .tab')][1]"
    open_entry(ide, "09_rsa_cracker")
    ide.wait('!!' + tab, what="the tab of the form")
    ide.js(f"{tab}.click()")
    html = ide.js(value)
    write(ide, html + "\n<!-- mine -->")
    open_entry(ide, bell)
    open_entry(ide, "09_rsa_cracker")
    ide.wait('!!' + tab, what="the tab of the form")
    ide.js(f"{tab}.click()")
    check(ide.js(value).endswith("<!-- mine -->"), "the change to the form was lost")
    ide.js("[...document.querySelectorAll('#doc-tabs button')].find(b => b.textContent === 'discard changes').click()")
    check(ide.js(value) == html, ide.js(value)[:60])


def again(ide, entry):
    """The page loaded once more, as after closing the browser: what was kept is still there."""
    ide.collect_errors()
    ide.call("Page.navigate", url=f"{ide.base}/?again={time.time()}#{entry}")
    ide.wait(f"document.readyState === 'complete' && window.qr2ide?.app.entry === {json.dumps(entry)} && !!window.qr2ide.app.compiled", what=f"{entry} once more")

def marks_of(ide, entry):
    open_picker(ide)
    marks = ide.js(f"[...document.querySelectorAll('.pick-card[data-entry=' + JSON.stringify({json.dumps(entry)}) + '] .pick-mark')].map(m => m.textContent)")
    ide.click("#btn-pick-close")
    return marks

@test
def changes_to_a_lesson_survive_a_reload(ide):
    bell, value = "02_bell_and_spooky_collapse", "document.getElementById('src').value"
    note = "(document.querySelector('#lesson-note:not([hidden], .info)') ? document.getElementById('lesson-note-text').textContent : '')"   # (the one of the first change has its own test)
    ide.open(bell)
    original = ide.js(value)
    check("Modified" not in marks_of(ide, bell), "nothing was changed yet")
    write(ide, original + "\n// kept\n")
    check("Modified" in marks_of(ide, bell), "the card should say that the lesson was changed")
    again(ide, bell)
    check(ide.js(value) == original + "\n// kept\n", "the change was lost with the page")
    check("Modified" in marks_of(ide, bell) and "Modified" not in marks_of(ide, "01_superposition_and_phase"), "the mark goes only on what was changed")
    check(ide.js("window.qr2ide.app.examples.find(e => e.id === window.qr2ide.app.entry).source") == original, "the lesson itself is never touched")
    # Restoring asks first, in the page.
    ide.click("#btn-reload")
    ide.click("#ask-no")
    check("// kept" in ide.js(value), "cancelled, nothing changes")
    ide.click("#btn-reload")
    ide.click("#ask-yes")
    ide.wait(f"{value} === {json.dumps(original)}", what="the original")
    check("Modified" not in marks_of(ide, bell) and ide.js("Object.keys(localStorage).filter(k => k.startsWith('oxid-qr2.lesson.')).length") == 0, "what was kept should be gone")
    again(ide, bell)
    check(ide.js(value) == original, "and stay gone")
    # With nothing to lose, it does not ask.
    ide.click("#btn-reload")
    check(ide.js("document.getElementById('ask').hidden"), "there was nothing to ask about")
    # An exercise is the same, though its answer lives on the server.
    ide.open("e:103_minus")
    start = ide.js(value)
    write(ide, start + "// kept too\n")
    check("Modified" in marks_of(ide, "e:103_minus"), "an exercise is marked as well")
    ide.wait(f"{STORED}.then(d => d.exercises['103_minus']?.source.includes('kept too'))", what="the answer on the server")
    again(ide, "e:103_minus")
    check("// kept too" in ide.js(value), "the answer was lost with the page")
    check(ide.text("#btn-reload") == "Restore the original exercise", ide.text("#btn-reload"))
    ide.click("#btn-reload")
    ide.click("#ask-yes")
    ide.wait(f"{value} === {json.dumps(start)}", what="the starting code")
    check("Modified" not in marks_of(ide, "e:103_minus"), "the mark should go away")
    # The version of a lesson that was edited is not the one that comes now.
    draft = {"files": {f"{bell}.qr2": {"text": original + "// mine", "original": "an older one"}}, "fields": {}}
    ide.open("01_superposition_and_phase")
    ide.js(f"localStorage.setItem('oxid-qr2.lesson.{bell}', {json.dumps(json.dumps(draft))})")
    again(ide, bell)
    button = lambda text: ide.js(f"[...document.querySelectorAll('#lesson-note button')].find(b => b.textContent === '{text}').click()")
    check(ide.js(note) == "This lesson changed since you edited it.", ide.js(note))
    button("See the new one")
    check(ide.js(value) == original and "Yours is still kept" in ide.js(note), "the new one should be on screen")
    button("Keep mine")
    check(ide.js(value).endswith("// mine") and ide.js(note) == "", "back to one's own")
    again(ide, bell)
    check(ide.js(value).endswith("// mine") and ide.js(note) == "", "once answered, it is not asked again")
    # The same for a form that comes in its own file; and this time the new one is taken.
    tab = "[...document.querySelectorAll('#doc-tabs .tab')][1]"
    rsa = "09_rsa_cracker"
    draft = {"files": {f"{rsa}.html": {"text": "<p>mine</p>", "original": "<p>older</p>"}}, "fields": {}}
    ide.js(f"localStorage.setItem('oxid-qr2.lesson.{rsa}', {json.dumps(json.dumps(draft))})")
    again(ide, rsa)
    ide.wait(f"{note} === 'This lesson changed since you edited it.'", what="the notice about the form")
    ide.js(f"{tab}.click()")
    check(ide.js(value) == "<p>mine</p>", ide.js(value)[:60])
    button("See the new one")
    check("<style" in ide.js(value) or "<div" in ide.js(value), ide.js(value)[:60])
    button("Use the new one")
    ide.click("#ask-yes")
    ide.wait(f"{note} === '' && !localStorage.getItem('oxid-qr2.lesson.{rsa}')", what="the original")
    # Another tab of the browser changes the lesson that is open here.
    ide.open(bell)
    other = ide.new_tab(f"{ide.base}/#{bell}")
    other.wait("!!window.qr2ide?.app.compiled", what="the other tab")
    write(other, other.js(value) + "\n// from the other tab")
    ide.wait(f"{value}.endsWith('// from the other tab')", what="the change made in the other tab")
    other.js("setTimeout(() => window.close()); 1")
    other.close()
    # Without room, it is said where the person is looking, and it is stored once there is.
    ide.open(bell)
    ide.js("window.__set = Storage.prototype.setItem; Storage.prototype.setItem = () => { throw new DOMException('full', 'QuotaExceededError') }")
    write(ide, original + "\n// no room\n")
    ide.wait(f"{note}.includes('no room for your changes')", what="the warning")
    ide.js("Storage.prototype.setItem = window.__set")
    write(ide, original + "\n// there is room\n")
    ide.wait(f"{note} === '' && localStorage.getItem('oxid-qr2.lesson.{bell}').includes('there is room')", what="the change to be stored")


@test
def the_first_change_to_a_lesson_says_where_it_is_kept(ide):
    bell, value = "02_bell_and_spooky_collapse", "document.getElementById('src').value"
    note = "(document.getElementById('lesson-note').hidden ? '' : document.getElementById('lesson-note-text').textContent)"
    button = lambda text: ide.js(f"[...document.querySelectorAll('#lesson-note button')].find(b => b.textContent === '{text}').click()")
    ide.open(bell)
    only_projects(ide)
    ide.js("fetch('/api/store/settings/lessonNotes', { method: 'DELETE' }).then(r => r.json())")
    ide.open(bell)
    check(ide.js(note) == "", "nothing to say before the first change")
    write(ide, ide.js(value) + "\n// mine\n")
    ide.wait(f"{note}.startsWith('You are editing a lesson. Your changes stay in this browser.')", what="the note")
    ide.js("document.getElementById('src').focus()")
    x, y, w, h = ide.rect("#lesson-note")
    check(y + h <= ide.rect("#editor")[1] + 1 and h < 60, f"the note should be above the editor, and small: {h}")
    check(ide.js("document.activeElement.id") == "src", "it takes nothing from who is writing")
    # From the note to a project of one's own, with the changes.
    button("Save a copy")
    ide.js("{ const i = document.getElementById('ask-input'); i.value = 'my_bell'; i.dispatchEvent(new Event('input')) }")
    ide.click("#ask-yes")
    ide.wait("window.qr2ide.app.project === 'my_bell'", what="the project")
    check("// mine" in ide.js(value) and ide.js(note) == "", "the copy has the changes, and a project has no note")
    write(ide, ide.js(value) + "// more\n")
    ide.wait(f"{STORED}.then(d => d.projects.my_bell.files['{bell}.qr2'].includes('// more'))", what="the project to save itself")
    check(ide.js(note) == "", "a project has no note")
    open_entry(ide, bell)
    check("// mine" in ide.js(value) and ide.js(note) == "", "it is not said again in that lesson")
    # Closed in one lesson, it stays closed there and only there.
    one = "01_superposition_and_phase"
    open_entry(ide, one)
    write(ide, ide.js(value) + "\n// mine\n")
    ide.wait(f"{note} !== ''", what="the note in another lesson")
    button("✕")
    check(ide.js(note) == "", "it should close")
    ide.wait(f"{STORED}.then(d => d.settings.lessonNotes?.length === 2)", what="the choice to be stored")
    again(ide, one)
    write(ide, ide.js(value) + "// and more\n")
    time.sleep(.6)
    check(ide.js(note) == "", "closed, it does not come back")
    # The exercises say it once for all of them.
    ide.open("e:103_minus")
    write(ide, ide.js(value) + "// mine\n")
    ide.wait(f"{note}.startsWith('You are editing an exercise. Your answer is kept')", what="the note in an exercise")
    button("✕")
    open_entry(ide, "e:102_plus")
    write(ide, "qreg q[1];\n")
    time.sleep(.6)
    check(ide.js(note) == "", "closed in one exercise, closed in all")
    # On a phone it leaves the editor in peace.
    ide.js("fetch('/api/store/settings/lessonNotes', { method: 'DELETE' }).then(r => r.json())")
    ide.resize(375, 812)
    try:
        ide.open(bell)
        write(ide, ide.js(value) + "\n// mine\n")
        ide.wait(f"{note} !== ''", what="the note on a phone")
        x, y, w, h = ide.rect("#lesson-note")
        check(x >= 0 and x + w <= 375 and h < 110 and y + h <= ide.rect("#editor")[1] + 1, f"on a phone: {[x, y, w, h]}")
    finally:
        ide.resize(1600, 1000)
        only_projects(ide)
        for table, key in (("exercises", "103_minus"), ("exercises", "102_plus"), ("settings", "lessonNotes")):
            ide.js(f"fetch('/api/store/{table}/{key}', {{ method: 'DELETE' }}).then(r => r.json())")


def reload_asks(ide):
    """Reloads as a person would. Did the browser ask first? (Then the page is left.)"""
    ide.mouse(*[ide.rect(".topbar")[2] / 2, 20])      # a page nobody touched never asks
    page = next(t for t in ide._targets() if t["type"] == "page" and t["url"].startswith(ide.base))
    watch = Socket(ide.debug, page["webSocketDebuggerUrl"])
    watch.call("Page.enable")
    ide.js("setTimeout(() => location.reload(), 50); 1")
    while (event := json.loads(watch._frame()).get("method")) not in ("Page.javascriptDialogOpening", "Page.loadEventFired"):
        pass
    asked = event == "Page.javascriptDialogOpening"
    if asked:
        watch.call("Page.handleJavaScriptDialog", accept=True)
    watch.close()
    ide.wait("document.readyState === 'complete' && !window.__here && !!window.qr2ide?.app.compiled", what="the page to load again")
    return asked


@test
def the_browser_asks_only_if_something_would_be_lost(ide):
    bell, value = "02_bell_and_spooky_collapse", "document.getElementById('src').value"
    ide.open("01_superposition_and_phase")
    again(ide, bell)                                  # (without `fresh`, so that a reload keeps what is stored)
    original = ide.js(value)
    # Reloaded at once, before the pause that stores what is typed: nothing is lost and nothing is asked.
    ide.js("window.__here = 1")
    write(ide, original + "\n// just typed")
    check(not reload_asks(ide), "everything is stored: there was nothing to ask")
    check(ide.js(value).endswith("// just typed"), "what was typed right before was lost")
    # When the browser refuses to store it, the page does not go away without a question.
    ide.js("window.__here = 1; Storage.prototype.setItem = () => { throw new DOMException('full', 'QuotaExceededError') }; 1")
    write(ide, original + "\n// cannot be stored")
    check(reload_asks(ide), "the change could not be stored: it should ask")
    check(ide.js(value).endswith("// just typed"), "the last version that was stored is the one that comes back")
    # And with nothing changed, nothing.
    ide.js("window.__here = 1")
    check(not reload_asks(ide), "nothing changed since: there was nothing to ask")


@test
def what_was_typed_in_a_form_comes_back(ide):
    ide.open("08_hello_form")
    ide.wait("window.qr2ide.app.panels.length === 1", what="the form")
    panel = ide.panel()
    # A real click, which the panels may dodge while they are still settling in their places.
    for _ in range(40):
        at = panel.wait("(() => { const r = document.querySelector('input[type=range]')?.getBoundingClientRect(); return r && r.width && [r.x + r.width * .8, r.y + r.height / 2] })()", what="the slider")
        x, y, w, h = ide.rect("#ui-host iframe")
        ide.mouse(x + at[0], y + at[1])
        time.sleep(.2)
        value = panel.js("document.querySelector('input[type=range]').value")
        if float(value) > 1.8:
            break
    check(float(value) > 1.8, f"the slider did not move: {value}")
    readout = panel.js("document.body.innerText")
    panel.close()
    ide.wait("Object.keys(window.qr2ide.app.fields).length === 1", what="the IDE to know it")
    check("Modified" not in marks_of(ide, "08_hello_form"), "using a form does not change the lesson")
    again(ide, "08_hello_form")
    panel = ide.panel()
    panel.wait(f"document.querySelector('input[type=range]')?.value === '{value}'", what="the value to come back")
    check(panel.js("document.body.innerText") == readout, "the form should answer to it as when it was moved")
    panel.close()


@test
def what_is_opened_is_never_behind_a_maximized_panel(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("document.querySelector('[data-panel=circuit] .btn-max').click()")
    ide.js("Dock.open('editor')")
    check(not ide.js("!!document.querySelector('.panel.maximized')"), "the circuit still covers the editor")
    ide.js("document.querySelector('[data-panel=circuit] .btn-max').click()")
    ide.js("Dock.openAll()")
    check(not ide.js("!!document.querySelector('.panel.maximized')"), "the circuit still covers the rest")
    # The keyboard keeps a place when the button it used goes away.
    ide.js("document.querySelector('[data-panel=circuit] .btn-close').click()")
    ide.js("{ const b = document.querySelector('#panels-closed button'); b.focus(); b.click() }")
    check(ide.js("document.activeElement.id") == "btn-panels", ide.js("document.activeElement.outerHTML.slice(0, 80)"))


@test
def remote_dialog_follows_the_open_program(ide):
    ide.open("08_hello_form")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-sweep').hidden", what="the sweep row")
    ide.click("#ibm-sweep-on")
    ide.js("{ const v = document.getElementById('ibm-sweep-values'); v.value = '-pi:pi:3'; v.dispatchEvent(new Event('input')) }")
    check("3 values in one job: -3.142, 0, 3.142" in ide.text("#ibm-sweep-note"), ide.text("#ibm-sweep-note"))
    # Focus and what was unfolded survive a redraw.
    ide.js("document.querySelector('#ibm-prep details').open = true; document.querySelector('#ibm-devices .selected').focus(); document.querySelector('#ibm-devices .selected').click()")
    ide.wait("!!document.querySelector('#ibm-prep details')", what="the translation")
    check(ide.js("!!document.activeElement.dataset.device"), "the keyboard lost its place")
    ide.click("#ibm-close")
    # Another program with the same parameter does not inherit the sweep.
    new_project(ide, "same_param")
    ide.wait("window.qr2ide.app.entry === 'p:same_param'", what="the new project")
    write(ide, "param theta = 1.0;\nqreg q[2];\ncreg c[2];\nry(theta) q[0];\nmeasure q -> c;\n")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-sweep').hidden", what="the sweep row")
    check(not ide.js("document.getElementById('ibm-sweep-on').checked"), "the sweep of another program is still on")
    ide.click("#ibm-close")
    ide.js("localStorage.removeItem('qr2.ibm.sweep.' + document.getElementById('ibm-program').textContent)")


@test
def picker_searches_and_opens_with_the_keyboard(ide):
    cards = lambda: ide.js("[...document.querySelectorAll('.pick-card')].map(c => c.dataset.entry)")
    focus = lambda: ide.js("document.activeElement.dataset.entry || document.activeElement.id")
    def search(text):
        ide.js(f"{{ const i = document.getElementById('pick-input'); i.value = {json.dumps(text)}; i.dispatchEvent(new Event('input')) }}")
    ide.open("02_bell_and_spooky_collapse")
    only_projects(ide, "my_bells")
    ide.open("02_bell_and_spooky_collapse")
    check(ide.text("#open-name") == "2 · Bell pairs and spooky collapse", ide.text("#open-name"))
    ide.js("document.querySelector('#menu-project .menu-btn').focus()")
    ide.key("o", modifiers=2, vk=79)
    ide.wait("!document.getElementById('picker').hidden", what="the picker")
    check(focus() == "pick-input", focus())
    check(ide.js("document.querySelector('.pick-card[aria-current]').dataset.entry") == "02_bell_and_spooky_collapse", "the open lesson stands out")
    check(ide.js("[...document.querySelectorAll('.pick-card')].every(c => c.querySelector('.pick-title').textContent && c.querySelector('.pick-sum').textContent)"), "every card says what it is about")
    check("p:my_bells" in cards() and any(c.startswith("e:") for c in cards()), "the three sections")
    # By number, by topic, with capitals and accents, and by what the summary says.
    search("12")
    check(cards()[0] == "12_openqasm_common_language", cards()[:3])
    search("SHÖR")
    check({"07_shor_n15_pure_gates", "11_rsa_vault"} <= set(cards()) and "02_bell_and_spooky_collapse" not in cards(), cards())
    check(ide.text("#pick-count") == f"{len(cards())} matches", ide.text("#pick-count"))
    search("zzz")
    check(cards() == [] and "Nothing matches" in ide.text("#pick-list"), ide.text("#pick-list"))
    # Enter opens the best match.
    search("grover")
    check(ide.js("document.querySelector('.pick-card.best').dataset.entry") == "04_grover_search", "the best match is highlighted")
    ide.key("Enter", vk=13)
    ide.wait("window.qr2ide.app.entry === '04_grover_search' && document.getElementById('picker').hidden", what="the Grover lesson")
    # Arrows: to the open card, along the row, down a row and back up to the box.
    open_picker(ide)
    ide.key("ArrowDown", vk=40)
    check(focus() == "04_grover_search", focus())
    ide.key("ArrowRight", vk=39)
    check(focus() == "05_qft_waves_of_colour", focus())
    ide.key("ArrowDown", vk=40)
    below = focus()
    check(below not in ("05_qft_waves_of_colour", "06_mps_60_qubits"), below)
    ide.key("ArrowUp", vk=38)
    check(focus() == "05_qft_waves_of_colour", focus())
    ide.key("Home", vk=36)
    ide.key("ArrowUp", vk=38)
    check(focus() == "pick-input", focus())
    ide.key("Escape", vk=27)
    check(ide.js("document.getElementById('picker').hidden"), "Esc closes it")
    ide.wait("document.activeElement.matches('#menu-project .menu-btn')", what="the focus back on the button")
    # From the menu, everything or one section, and the focus comes back to the menu.
    for button, first in [("#btn-choose", "01_superposition_and_phase"), ("#btn-exercises", "e:"), ("#btn-projects", "p:my_bells")]:
        ide.click("#menu-project .menu-btn")
        ide.js(f"document.querySelector('{button}').focus()")
        ide.click(button)
        kind = lambda c: c[:2] if c[1] == ":" else "lesson"
        check(cards()[0].startswith(first) and len({kind(c) for c in cards()}) == (3 if button == "#btn-choose" else 1), f"{button}: {cards()[:3]}")
        time.sleep(0.1)
        ide.key("Escape", vk=27)
        ide.wait("document.activeElement.matches('#menu-project .menu-btn')", what="the focus back on the menu")
    # One section, and a project with a click.
    open_picker(ide)
    ide.js("document.querySelector('#pick-sections [data-section=project]').click()")
    check(cards() == ["p:my_bells"] and ide.js("!!document.getElementById('pick-new')"), cards())
    ide.js("document.querySelector('.pick-card').click()")
    ide.wait("window.qr2ide.app.project === 'my_bells'", what="the project")
    check(ide.text("#open-name") == "my_bells", ide.text("#open-name"))


@test
def the_page_rests_when_nothing_changes(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("(() => { const p = CanvasRenderingContext2D.prototype, old = p.clearRect; window.__draws = 0; p.clearRect = function (...a) { if (this.canvas.id === 'cv-qubits') window.__draws++; return old.apply(this, a); }; })()")
    # How many the browser could draw is counted too: a slow computer never gets past the resting rate.
    ide.js("window.__frames = 0; (function f() { window.__frames++; requestAnimationFrame(f); })()")
    per_second = lambda during: ide.js("new Promise((done) => { window.__draws = window.__frames = 0; const t = setInterval(() => { %s }, 100); setTimeout(() => { clearInterval(t); done(window.__draws); }, 1000); })" % during)
    time.sleep(1.3)
    resting = per_second("")
    moving = per_second("window.dispatchEvent(new Event('pointermove'))")
    check(1 <= resting <= 17, f"{resting} drawings per second at rest")
    possible = ide.js("window.__frames")
    check(moving > resting * 1.5 or possible < 30, f"{moving} drawings per second while the mouse moves, {resting} at rest, {possible} possible")


def main():
    wanted = sys.argv[1:]
    # `--part 2/3` runs one third of them: check.sh runs the parts side by side.
    part, parts = 1, 1
    if "--part" in wanted:
        at = wanted.index("--part")
        part, parts = map(int, wanted[at + 1].split("/"))
        del wanted[at:at + 2]
    chosen = [t for t in TESTS if not wanted or any(w in t.__name__ for w in wanted)][part - 1::parts]
    ide = Ide()
    failed = 0
    try:
        for t in chosen:
            start = time.time()
            try:
                t(ide)
                errors = ide.collect_errors()
                check(not errors, f"JavaScript errors: {errors}")
                print(f"  ok    {t.__name__}  ({time.time() - start:.1f} s)")
            except Exception as e:
                failed += 1
                ide.errors.clear()
                print(f"  FAIL  {t.__name__}: {e}")
                if not isinstance(e, (AssertionError, TimeoutError)):
                    traceback.print_exc()
    finally:
        ide.stop()
    print(f"\n{len(chosen) - failed} passed, {failed} failed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
