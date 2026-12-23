#!/usr/bin/env python3
"""Regenerates every screenshot of the tutorial into docs/img/.

    cargo build --release
    python3 tools/ui/screenshots.py            # all of them
    python3 tools/ui/screenshots.py ibm help   # only the files whose name contains a word

Like the tests, it uses a private server and stand-ins for IBM Quantum and
IonQ (see browser.py), so those pictures show example devices and results and
never an account.
"""
import json, os, sys, time
from browser import Ide, ROOT, Socket

OUT = os.path.join(ROOT, "docs", "img")
SHOTS = []
def shot(*names):
    def register(fn):
        SHOTS.append((names, fn))
        return fn
    return register

STATE = "document.getElementById('st-state').dataset.state"

def save(ide, name, clip=None):
    time.sleep(0.35)  # let transitions and canvases settle
    ide.shot(os.path.join(OUT, name + ".png"), clip)
    print("  wrote docs/img/" + name + ".png")

def next_breakpoint(ide, times=1):
    for _ in range(times):
        before = ide.js("window.qr2ide.app.frame.pc")
        ide.click("#btn-next")
        ide.wait(f"window.qr2ide.app.frame.pc !== {before} && {STATE} !== 'running'", what="the next breakpoint")

def in_panel(ide, steps, done, timeout=60):
    """Runs JavaScript steps inside the lesson panel and waits for `done` there."""
    panel = ide.panel()
    for expr in steps:
        panel.wait("document.readyState === 'complete'")
        panel.js(expr)
        time.sleep(0.3)
    panel.wait(done, timeout=timeout, what="the panel result")
    panel.close()

click = lambda sel: f"document.querySelector({json.dumps(sel)}).click()"
note_has = lambda word: f"document.getElementById('note').textContent.includes({json.dumps(word)})"


@shot("01-overview")
def overview(ide):
    ide.open("01_superposition_and_phase")
    save(ide, "01-overview")

@shot("02-breakpoint", "11-collapse")
def bell(ide):
    ide.open("02_bell_and_spooky_collapse")
    next_breakpoint(ide, 2)
    save(ide, "02-breakpoint")
    next_breakpoint(ide)
    r = ide.rect("#cv-qubits")
    ide.mouse(r[0] + r[2] * 0.25, r[1] + r[3] * 0.5)
    time.sleep(0.8)
    save(ide, "11-collapse")

@shot("03-step-back", "04-circuit", "12-project-menu", "13-palette", "14-lab", "15-engine")
def teleportation(ide):
    ide.open("03_quantum_teleportation")
    next_breakpoint(ide, 3)
    for button in ("#btn-step", "#btn-step", "#btn-back"):
        ide.click(button)
        time.sleep(0.5)
    save(ide, "03-step-back")
    save(ide, "04-circuit", ide.rect("[data-panel=circuit]"))
    ide.click("#menu-project .menu-btn")
    save(ide, "12-project-menu", [0, 0, 900, 700])
    ide.js("document.body.click()")
    ide.key("k", "KeyK", modifiers=2, vk=75)
    ide.wait("!document.getElementById('palette').hidden")
    ide.js("(() => { const i = document.getElementById('palette-input'); i.value = 'show'; i.dispatchEvent(new Event('input')); })()")
    save(ide, "13-palette")
    ide.key("Escape", vk=27)
    ide.click("[data-mode=lab]")
    ide.click("[data-out=spectrum]")
    save(ide, "14-lab")
    ide.click("#btn-engine")
    save(ide, "15-engine")
    ide.key("Escape", vk=27)
    ide.click("[data-mode=learn]")

@shot("35-many-runs")
def many_runs(ide):
    ide.open("05_qft_waves_of_colour")
    ide.click("#btn-many")
    ide.wait("window.qr2ide.app.runs.total === 1000", what="the thousand runs")
    time.sleep(1)
    save(ide, "35-many-runs")
    ide.click("[data-mode=learn]")

@shot("05-resources")
def resources(ide):
    ide.open("07_shor_n15_pure_gates")
    ide.click("#btn-estimate")
    ide.wait("document.getElementById('log').textContent.length > 200", what="the resource estimate")
    ide.click("[data-panel=output] .btn-max")
    save(ide, "05-resources")
    ide.click("[data-panel=output] .btn-max")
    ide.click("[data-mode=learn]")

@shot("06-form")
def form(ide):
    ide.open("08_hello_form")
    in_panel(ide, [click("#measure_btn")], "document.getElementById('output').textContent.includes('out of 50')")
    save(ide, "06-form")

@shot("07-control-flow")
def control_flow(ide):
    ide.open("13_run_time_control")
    next_breakpoint(ide, 4)
    save(ide, "07-control-flow")

@shot("08-noise", "16-help")
def noise_and_help(ide):
    ide.open("14_noise_and_correction")
    ide.click("#btn-help")
    ide.click("[data-help=language]")
    save(ide, "16-help")
    ide.key("Escape", vk=27)
    in_panel(ide, [click("button")], "!document.querySelector('button').disabled")
    time.sleep(1)
    save(ide, "08-noise")

@shot("46-side-by-side", "47-explained", "48-two-languages")
def side_by_side(ide):
    ide.open("04_grover_search")
    ide.click("#chk-twin")
    ide.wait("document.querySelectorAll('#twin-hl .ln').length > 40", what="the other side")
    ide.js("(() => { const s = document.getElementById('src'); s.focus({preventScroll: true}); const at = s.value.indexOf('compute {'); s.setSelectionRange(at, at); document.getElementById('editor').scrollTop = 780; })(); 1")
    time.sleep(0.4)
    save(ide, "46-side-by-side")
    ide.js("[...document.querySelectorAll('#twin-hl .ln')].find(l => l.textContent.includes('ctrl(5) @')).scrollIntoView({block: 'center'}); 1")
    time.sleep(0.3)
    x, y = ide.js("(() => { const r = [...document.querySelectorAll('#twin-hl .ln')].find(l => l.textContent.includes('ctrl(5) @')).getBoundingClientRect(); return [r.left + 110, r.top + 9]; })()")
    ide.js(f"document.elementFromPoint({x}, {y}).dispatchEvent(new MouseEvent('mousemove', {{bubbles: true, clientX: {x}, clientY: {y}}})); 1")
    ide.wait("!document.getElementById('explain').hidden", what="the explanation")
    save(ide, "47-explained")
    ide.open("12b_from_qr2_to_openqasm")
    ide.wait("[...document.querySelectorAll('#twin-hl .ln')].some(l => l.textContent.includes('PHRASE 5'))", what="the translation of the lesson")
    ide.js("(() => { const s = document.getElementById('src'); s.focus({preventScroll: true}); const at = s.value.indexOf('  for i in 0..n'); s.setSelectionRange(at, at); document.querySelector('#hl .twin-mark').scrollIntoView({block: 'center'}); })(); 1")
    save(ide, "48-two-languages")
    ide.click("#chk-twin")


@shot("44-picker", "09-export-qasm", "10-project")
def export_and_project(ide):
    ide.open("01_superposition_and_phase")
    # One lesson with changes, to show its mark.
    ide.js("(() => { const s = document.getElementById('src'); s.value += '\\n// mine\\n'; s.dispatchEvent(new Event('input')); })()")
    ide.js("document.dispatchEvent(new KeyboardEvent('keydown', {key: 'o', ctrlKey: true, bubbles: true}))")
    save(ide, "44-picker")
    ide.click("#btn-pick-close")
    ide.open("04_grover_search")
    ide.click("#btn-export")
    ide.wait("window.qr2ide.app.docs.some(d => d.kind === 'export')", what="the exported tab")
    ide.js("(() => { const e = document.getElementById('editor'), n = window.qr2ide.app.docs.at(-1).text.split('\\n').findIndex(l => l.startsWith('gate ')); e.scrollTop = (n - 3) * (e.scrollHeight / window.qr2ide.app.docs.at(-1).text.split('\\n').length); })()")
    time.sleep(1)
    save(ide, "09-export-qasm")
    ide.click("#btn-new")
    ide.js("document.getElementById('ask-input').value = 'my_first_project'; document.getElementById('ask-yes').click()")
    ide.wait("window.qr2ide?.app.entry.startsWith('p:')", what="the new project")
    ide.js("[...document.querySelectorAll('.doc-tabs button')].find(b => b.textContent.includes('form') && !b.textContent.includes('remove')).click()")
    ide.js("document.getElementById('ask-input').value = 'controls'; document.getElementById('ask-yes').click()")
    time.sleep(1.2)
    save(ide, "10-project")

@shot("17-phase-estimation", "18-bb84", "19-trotter", "20-qaoa", "21-vqe")
def algorithms(ide):
    for lesson, steps, done, name in [
        ("15_phase_estimation", [click("#go")], note_has("5/16"), "17-phase-estimation"),
        ("16_bb84_key_distribution", [click("#eve"), click("#go")], "document.getElementById('note').textContent.length > 40", "18-bb84"),
        ("17_trotter_spin_chain", [click("#go")], note_has("ifference"), "19-trotter"),
        ("18_qaoa_maxcut", [click("#go")], note_has("verage cut"), "20-qaoa"),
        ("19_vqe_hydrogen", [click("#sweep")], "document.getElementById('note').textContent.length > 40", "21-vqe"),
    ]:
        ide.open(lesson)
        next_breakpoint(ide, 2)
        in_panel(ide, steps, done)
        if lesson.startswith("19"):
            in_panel(ide, [click("#opt")], note_has("started at"))
        save(ide, name)

@shot("22-lattices-lwe", "23-ml-kem", "24-hash-signatures", "25-grover-aes")
def post_quantum(ide):
    settled = "[...document.querySelectorAll('p[id]')].some(p => p.textContent.length > 40)"
    for lesson, steps, name in [
        ("20_lattices_and_lwe", ["(() => { const s = document.getElementById('lattice'), r = s.getBoundingClientRect(); s.dispatchEvent(new MouseEvent('click', {clientX: r.left + r.width * 0.60, clientY: r.top + r.height * 0.36, bubbles: true})); })()",
                                click("#gen"), click("#c1"), click("#atk")], "22-lattices-lwe"),
        ("21_mini_ml_kem", [click("#b1"), click("#b2"), click("#b3")], "23-ml-kem"),
        ("22_hash_signatures", [click("#sign"), "document.getElementById('msg').value = 'pay 9999 to Eve'", click("#sign"),
                                "document.querySelector('g[data-leaf=\"5\"]').dispatchEvent(new MouseEvent('click', {bubbles: true}))"], "24-hash-signatures"),
        ("23_grover_against_aes", [click("#go")], "25-grover-aes"),
    ]:
        ide.open(lesson)
        # A click computed on a drawing without a size yet would be NaN.
        in_panel(ide, [], "[...document.querySelectorAll('svg')].every(s => s.getBoundingClientRect().width > 0)")
        in_panel(ide, steps, settled)
        time.sleep(3 if lesson.startswith("23") else 1.5)
        save(ide, name)

@shot("52-vault-import")
def vault_import(ide):
    # A key made on a website (dCode's convention: the bytes of "Hi" as one
    # number), pasted in and broken. Made-up values: N = 1361 × 2003.
    ide.open("11_rsa_vault")
    in_panel(ide, ["(r => { r.checked = true; r.dispatchEvent(new Event('change')); })(document.querySelector('input[name=mode][value=import]'))",
                   "document.getElementById('paste').open = true; document.getElementById('in-all').value = 'C=2411070\\nE=65537\\nN=2726083'",
                   click("#fill"), click("#crack")],
             "!document.getElementById('opened').hidden && document.getElementById('plaintext').textContent === 'Hi'", timeout=120)
    # Tall enough for the key, as pasted, and the vault opened below it.
    ide.resize(1600, 1500)
    ide.click("[data-panel=ui] .btn-max")
    in_panel(ide, ["document.getElementById('paste').open = false; scrollTo(0, 0)"], "true")
    save(ide, "52-vault-import")
    ide.click("[data-panel=ui] .btn-max")
    ide.resize(1600, 1000)

@shot("41-remote-form")
def remote_form(ide):
    # Lesson 8's form inside the dialog, simulated on a practice copy.
    ide.open("08_hello_form")
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-form iframe') && !!document.querySelector('.ibm-device.practice')", what="the form in the dialog")
    ide.click(".ibm-device.practice")
    ide.wait("!document.getElementById('ibm-local').disabled", what="the practice copy, translated")
    # The dialog's copy of the form: the frame as wide as the one in the dialog.
    width = ide.js("document.querySelector('#ibm-form iframe').clientWidth")
    for target in [t for t in ide._targets() if t["type"] == "iframe"]:
        frame = Socket(ide.debug, target["webSocketDebuggerUrl"])
        if frame.js("innerWidth") == width:
            frame.js("theta.value = 2; theta.oninput(); document.getElementById('measure_btn').click()")
            frame.close()
            break
        frame.close()
    ide.wait("document.querySelector('#ibm-form .rf-state').textContent.includes('asks for')", what="the form's request")
    ide.click("#ibm-local")
    ide.wait("document.querySelector('#ibm-form .rf-state').textContent.includes('got 50 runs')", what="the answer, back in the form")
    ide.js("document.getElementById('ibm-form').scrollIntoView({ block: 'start' })")
    save(ide, "41-remote-form")
    ide.click("#ibm-close")

@shot("26-ibm-connect", "37-ibm-practice", "27-ibm-run", "28-ibm-results", "38-ibm-expectation-values", "39-ibm-sweep", "40-ibm-jobs-elsewhere")
def ibm(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.connected = false")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-signin').hidden")
    save(ide, "26-ibm-connect")
    ide.click("#ibm-practice")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('two-qubit gate')", what="the practice translation")
    save(ide, "37-ibm-practice")
    ide.click("#ibm-to-signin")
    ide.js("document.getElementById('ibm-key').value = 'k'.repeat(44); document.getElementById('ibm-crn').value = 'crn:v1:example'; document.getElementById('ibm-connect').click()")
    ide.wait("document.querySelector('.ibm-device.selected')?.dataset.device === 'ibm_example_a'", what="a real device")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    save(ide, "27-ibm-run")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip').textContent === 'Completed'", what="the job completing")
    save(ide, "28-ibm-results")
    # Expectation values of a Bell pair, with both corrections.
    ide.click("[data-ibm-tab=run]")
    ide.click("[data-kind=estimator]")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button for values")
    ide.js("document.getElementById('ibm-observables').value = 'ZZ\\nXX\\n0.5 Z0 + 0.5 Z1'; document.getElementById('ibm-zne').checked = true")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip')?.textContent === 'Completed' && !!document.querySelector('.ibm-job.open .ibm-values')", what="the values")
    save(ide, "38-ibm-expectation-values")
    ide.click("[data-ibm-tab=run]")
    ide.click("[data-kind=sampler]")
    # A parameter swept in one job: a rotation followed by a cnot.
    ide.key("Escape", vk=27)
    ide.js("(() => { const s = document.getElementById('src'); s.value = 'param theta = 0.5;\\nqreg q[2];\\ncreg c[2];\\nry(theta) q[0];\\ncnot q[0], q[1];\\nmeasure q -> c;\\n'; s.dispatchEvent(new Event('input')); })()")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-sweep').hidden", what="the sweep row")
    ide.js("{ document.getElementById('ibm-sweep-on').checked = true; const v = document.getElementById('ibm-sweep-values'); v.value = '0:pi:9'; v.dispatchEvent(new Event('input')) }")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button for the sweep")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip')?.textContent === 'Completed' && !!document.querySelector('.ibm-job.open .ibm-chart circle')", what="the swept job")
    ide.js("{ const s = document.querySelector('.ibm-job.open [data-pick]'); s.value = '11'; s.dispatchEvent(new Event('change')) }")
    save(ide, "39-ibm-sweep")
    # Jobs made elsewhere, brought into the list.
    ide.click("[data-ibm-tab=jobs]")
    ide.click("#ibm-remote-open")
    ide.wait("!!document.querySelector('[data-import=qiskit-job-1]')", what="the jobs at IBM")
    ide.click("[data-import=qiskit-job-1]")
    ide.wait("document.querySelector('.ibm-job.open .ibm-job-title')?.textContent === 'Sampler job made elsewhere'", what="the job brought in")
    save(ide, "40-ibm-jobs-elsewhere")
    ide.click("#ibm-remote-close")
    ide.js("window.__ibm.jobs = window.__ibm.jobs.filter((j) => j.id !== 'qiskit-job-1')")
    ide.click("[data-ibm-tab=run]")
    ide.js("{ document.getElementById('ibm-sweep-on').checked = false; document.getElementById('ibm-sweep-on').dispatchEvent(new Event('change')) }")
    ide.key("Escape", vk=27)



@shot("40-ionq-run", "41-ionq-results")
def ionq(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.openRemote('ionq', 'run')")
    ide.wait("!document.getElementById('ionq-send').disabled", what="the Send button")
    save(ide, "40-ionq-run")
    ide.click("#ionq-send")
    ide.wait("document.querySelector('#ionq-joblist .open .ibm-chip')?.textContent === 'Completed'", what="the job completing")
    save(ide, "41-ionq-results")
    ide.js("window.openRemote('ibm')")
    ide.key("Escape", vk=27)


@shot("51-ionq-sweep")
def ionq_sweep(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.qr2ide.app.docs[0].text = 'param theta = 0.5;\\nqreg q[2];\\ncreg c[2];\\nry(theta) q[0];\\ncnot q[0], q[1];\\nmeasure q -> c;\\n'; window.__ionq.connected = true; window.openRemote('ionq', 'run', 'forte-1')")
    ide.wait("!document.getElementById('ionq-sweep').hidden", what="the sweep row")
    ide.js("document.getElementById('ionq-sweep-on').click(); const v = document.getElementById('ionq-sweep-values'); v.value = '0:pi:9'; v.dispatchEvent(new Event('input'))")
    ide.wait("!document.getElementById('ionq-send').disabled", what="the Send button")
    ide.click("#ionq-send")
    ide.wait("!!document.querySelector('#ionq-joblist .open .ibm-chart circle.device')", what="the points of IonQ")
    save(ide, "51-ionq-sweep")
    ide.click("#ibm-close")


@shot("50-ionq-price")
def ionq_price(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ionq.connected = true; window.openRemote('ionq', 'run', 'qpu.forte-enterprise-1')")
    ide.wait("document.getElementById('ionq-price').textContent.includes('USD')", what="the price")
    ide.js("document.getElementById('ionq-price').scrollIntoView({block: 'center'})")
    save(ide, "50-ionq-price")
    ide.click("#ibm-close")


@shot("49-compare-devices")
def compare_devices(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ionq.connected = true; window.openRemote('compare')")
    ide.wait("!!document.querySelector('#remote-compare .cmp-best')", what="the recommendation")
    save(ide, "49-compare-devices")
    ide.click("#ibm-close")


@shot("42-ionq-rewritten")
def ionq_rewritten(ide):
    # Teleportation decides on measured bits: what IonQ gets instead, and its cost.
    ide.open("03_quantum_teleportation")
    ide.js("window.openRemote('ionq', 'run')")
    ide.wait("!!document.querySelector('#ionq-prep .remote-rewrites')", what="the rewrite")
    ide.js("document.querySelector('#ionq-prep .remote-rewrites').scrollIntoView({block: 'center'})")
    save(ide, "42-ionq-rewritten")
    ide.js("window.openRemote('ibm')")
    ide.key("Escape", vk=27)


@shot("45-noise-warning")
def noise_warning(ide):
    # The vault's circuit is far beyond any device: estimated, not translated.
    ide.open("11_rsa_vault")
    ide.js("window.__ibm.translate = true; window.openRemote('ibm', 'run')")
    ide.wait("!!document.querySelector('#ibm-prep .tr-held')", what="the warning")
    save(ide, "45-noise-warning")
    ide.js("window.__ibm.translate = false")
    ide.key("Escape", vk=27)


@shot("43-simulator-only")
def simulator_only(ide):
    ide.open("06b_clifford_200_qubits")
    save(ide, "43-simulator-only")


@shot("30-next-lesson")
def next_lesson(ide):
    ide.open("01_superposition_and_phase")
    ide.click("#btn-run")
    ide.wait("!document.getElementById('next-lesson').hidden", what="the next-lesson strip")
    time.sleep(1.0)
    save(ide, "30-next-lesson")
    ide.js("fetch('/api/store/settings/lessonsDone', { method: 'DELETE' }).then(r => r.json())")


@shot("53-lesson-note")
def lesson_note(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("(() => { const s = document.getElementById('src'); s.value = s.value.replace('h alice', 'ry(1.0) alice'); s.dispatchEvent(new Event('input')); })()")
    ide.wait("!document.getElementById('lesson-note').hidden", what="the note")
    time.sleep(1)
    save(ide, "53-lesson-note")


@shot("31-exercise")
def exercise(ide):
    ide.open("e:102_plus")
    ide.js("(() => { const s = document.getElementById('src'); s.value = 'qreg q[1];\\n\\nx q[0];\\nh q[0];\\n'; s.dispatchEvent(new Event('input')); })()")
    ide.click("#btn-ex-hint")
    ide.click("#btn-run")
    ide.wait(f"{STATE} === 'finished'", what="the run")
    ide.click("#btn-ex-check")
    ide.wait("!document.getElementById('ex-verdict').hidden", what="the verdict")
    save(ide, "31-exercise")


@shot("29-phone")
def phone(ide):
    try:
        ide.resize(390, 800)
        ide.open("02_bell_and_spooky_collapse")
        ide.click("#btn-next")
        ide.wait("document.getElementById('st-state').dataset.state === 'paused'")
        ide.click("#btn-next")
        time.sleep(1.2)
        save(ide, "29-phone")
    finally:
        ide.resize(1600, 1000)

@shot("36-light-theme")
def light_theme(ide):
    try:
        ide.system_theme("light")
        ide.open("03_quantum_teleportation", mode="lab")
        next_breakpoint(ide, 2)
        ide.click("#out-tabs [data-out=spectrum]")
        save(ide, "36-light-theme")
    finally:
        ide.system_theme("dark")


# ── The assistant, answered from a script (fake_model.py) ──

def script_assistant(ide):
    """Connects a stand-in provider and opens lesson 2 with an empty chat."""
    from fake_model import FakeModel
    fake = FakeModel()
    ide.open("02_bell_and_spooky_collapse")
    body = json.dumps({"provider": "ollama", "base_url": fake.url, "model": "example-large"})
    ide.js(f"fetch('/api/ai/configure', {{ method: 'POST', headers: {{ 'content-type': 'application/json' }}, body: JSON.stringify({body}) }}).then(() => {{ sessionStorage.clear(); location.reload(); }})")
    time.sleep(0.6)
    ide.wait("window.qr2ide?.app.compiled && document.getElementById('btn-ai').dataset.on === '1'", what="the connected assistant")
    if ide.js("document.getElementById('ai').hidden"):
        ide.click("#btn-ai")
    return fake

def close_assistant(ide, fake):
    ide.js("fetch('/api/ai/forget', { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{\"provider\":\"ollama\"}' }).then(() => sessionStorage.clear())")
    ide.click("#ai-close")
    fake.close()


@shot("32-assistant-settings")
def assistant_settings(ide):
    fake = script_assistant(ide)
    try:
        ide.click("#ai-config")
        ide.wait("document.getElementById('ai-models-note').textContent.startsWith('3 models')", what="the models")
        # The usual address instead of the one of the stand-in, and the usual place of the file.
        ide.js("(() => { const u = document.getElementById('ai-url'); u.value = 'http://localhost:11434'; u.dispatchEvent(new Event('input')); document.getElementById('ai-where').textContent = '~/.config/oxid-qr2/ai.json'; document.getElementById('ai-model').value = ''; document.getElementById('ai-model').click(); })()")
        time.sleep(0.3)
        save(ide, "32-assistant-settings")
        ide.key("Escape", vk=27)
        ide.click("#ai-dialog-close")
    finally:
        close_assistant(ide, fake)


@shot("33-assistant-context")
def assistant_context(ide):
    fake = script_assistant(ide)
    try:
        ide.js("(() => { const i = document.getElementById('ai-input'); i.focus(); i.value = 'Why do both qubits lose their needle? @'; i.selectionStart = i.value.length; i.dispatchEvent(new Event('input')); })()")
        time.sleep(0.5)
        save(ide, "33-assistant-context")
    finally:
        close_assistant(ide, fake)


@shot("34-assistant-change")
def assistant_change(ide):
    fake = script_assistant(ide)
    try:
        ide.click("#btn-reset")
        name = "02_bell_and_spooky_collapse.qr2"
        fake.script = [
            {"text": "I will replace the first gate with a rotation, so the balance between the two results depends on an angle.",
             "tools": [("edit_file", {"file": name, "old_text": "h alice[0];", "new_text": "param theta = pi/3;\nry(theta) alice[0];"})]},
            {"tools": [("run_program", {"shots": 1000})]},
            {"text": "Done. With `theta = π/3` the state is √3/2 |00⟩ + 1/2 |11⟩, so in 1000 runs:\n\n| result | expected |\n|---|---|\n| 00 | 75 % |\n| 11 | 25 % |\n\nThe qubits still agree every time: they are entangled, but no longer half and half. With `theta = π/2` you get the original pair back.",
             "tools": [("point_at", {"target": "next_breakpoint", "note": "Press it to watch the needles"})]},
            {"text": "Press ⏩ three times and compare the length of the needles."}]
        ide.js("(() => { document.getElementById('ai-input').value = 'I want one result to be more likely than the other. How?'; document.getElementById('ai-send').click(); })()")
        time.sleep(0.5)
        ide.wait("document.getElementById('ai-stop').hidden && document.getElementById('ai-chat').textContent.includes('three times')", what="the answer")
        time.sleep(0.4)
        save(ide, "34-assistant-change")
    finally:
        close_assistant(ide, fake)


def main():
    wanted = sys.argv[1:]
    ide = Ide()
    try:
        for names, fn in SHOTS:
            if not wanted or any(w in n for w in wanted for n in names):
                fn(ide)
        errors = ide.collect_errors()
    finally:
        ide.stop()
    if errors:
        sys.exit(f"JavaScript errors while taking the screenshots: {errors}")


if __name__ == "__main__":
    main()
