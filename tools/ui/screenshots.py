#!/usr/bin/env python3
"""Regenerates every screenshot of the tutorial into docs/img/.

    cargo build --release
    python3 tools/ui/screenshots.py            # all of them
    python3 tools/ui/screenshots.py ibm help   # only the files whose name contains a word

Like the tests, it uses a private server and a stand-in for IBM Quantum
(see browser.py), so the IBM pictures show example devices and results and
never an account.
"""
import json, os, sys, time
from browser import Ide, ROOT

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
    save(ide, "12-project-menu", [0, 0, 900, 340])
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

@shot("09-export-qasm", "10-project")
def export_and_project(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.click("#btn-export")
    time.sleep(1)
    save(ide, "09-export-qasm")
    ide.js("window.prompt = () => 'my_first_project'")
    ide.click("#btn-new")
    ide.wait("document.getElementById('sel-example').value.startsWith('p:')", what="the new project")
    ide.js("window.prompt = () => 'controls'")
    ide.js("[...document.querySelectorAll('.doc-tabs button')].find(b => b.textContent.includes('form') && !b.textContent.includes('remove')).click()")
    time.sleep(1.2)
    save(ide, "10-project")

@shot("17-phase-estimation", "18-bb84", "19-trotter", "20-qaoa", "21-vqe")
def algorithms(ide):
    for lesson, steps, done, name in [
        ("15_phase_estimation", [click("#go")], note_has("5/16"), "17-phase-estimation"),
        ("16_bb84_key_distribution", [click("#go")], "document.getElementById('note').textContent.length > 40", "18-bb84"),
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

@shot("26-ibm-connect", "27-ibm-run", "28-ibm-results")
def ibm(ide):
    ide.open("02_bell_and_spooky_collapse")
    ide.js("window.__ibm.connected = false")
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-signin').hidden")
    save(ide, "26-ibm-connect")
    ide.js("window.__ibm.connected = true")
    ide.key("Escape", vk=27)
    ide.click("#btn-ibm")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    save(ide, "27-ibm-run")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip').textContent === 'Completed'", what="the job completing")
    save(ide, "28-ibm-results")
    ide.key("Escape", vk=27)


@shot("30-next-lesson")
def next_lesson(ide):
    ide.open("01_superposition_and_phase")
    ide.click("#btn-run")
    ide.wait("!document.getElementById('next-lesson').hidden", what="the next-lesson strip")
    time.sleep(1.0)
    save(ide, "30-next-lesson")
    ide.js("fetch('/api/store/settings/lessonsDone', { method: 'DELETE' }).then(r => r.json())")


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
