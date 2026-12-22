#!/usr/bin/env python3
"""End-to-end tests of the IDE in a headless browser.

    cargo build --release
    python3 tools/ui/test_ui.py            # every test
    python3 tools/ui/test_ui.py ibm help   # only the tests whose name contains a word

Needs Chrome, Chromium, Edge or Brave (set CHROME to choose). It starts its
own server on a free port and never touches a real IBM Quantum account: see
browser.py.
"""
import glob, json, os, sys, time, traceback
from browser import Ide, ROOT

TESTS = []
def test(fn):
    TESTS.append(fn)
    return fn

def check(condition, message):
    if not condition:
        raise AssertionError(message)

def set_source(ide, text):
    ide.js(f"(() => {{ const s = document.getElementById('src'); s.value = {json.dumps(text)}; s.dispatchEvent(new Event('input')); }})()")

def compile_now(ide):
    ide.js("document.getElementById('src').dispatchEvent(new KeyboardEvent('keydown', {key: 'Enter', ctrlKey: true, bubbles: true}))")


@test
def loads_and_lists_every_lesson(ide):
    ide.open("01_superposicion_y_fase")
    ide.wait("document.getElementById('st-state').dataset.state === 'idle'", what="a connected session")
    lessons = ide.js("[...document.querySelectorAll('#sel-example option')].map(o => o.value).filter(v => /^\\d\\d_/.test(v))")
    on_disk = len(glob.glob(os.path.join(ROOT, "crates", "oxid-qr2d", "examples_qr2", "*.es.qr2")))
    check(len(lessons) == on_disk, f"{on_disk} lessons on disk, {len(lessons)} in the selector")
    check(ide.text("#compile-info").startswith("✓"), "the first lesson should compile: " + ide.text("#compile-info"))


@test
def every_lesson_compiles_and_shows_its_panel(ide):
    ide.open("01_superposicion_y_fase")
    lessons = ide.js("[...document.querySelectorAll('#sel-example option')].map(o => o.value).filter(v => /^\\d\\d_/.test(v))")
    for lesson in lessons:
        ide.open(lesson)
        info = ide.text("#compile-info")
        check(info.startswith("✓"), f"{lesson}: {info}")
        check(ide.text("#lesson-card").strip() != "", f"{lesson}: empty lesson card")
    check(not ide.collect_errors(), f"JavaScript errors while visiting lessons: {ide.errors}")


@test
def run_step_and_step_back(ide):
    ide.open("02_bell_y_colapso_fantasmal")
    ide.click("#btn-next")
    ide.wait("document.getElementById('st-state').dataset.state === 'paused'", what="the first breakpoint")
    ide.click("#btn-step")
    at = ide.wait("window.qr2ide.app.frame.pc > 0 && window.qr2ide.app.frame.pc", what="a step forward")
    ide.click("#btn-back")
    ide.wait(f"window.qr2ide.app.frame.pc < {at}", what="a step back")
    ide.click("#btn-run")
    ide.wait("document.getElementById('st-state').dataset.state === 'finished'", what="the end of the program")
    creg = ide.text("#creg-line")
    check("00" in creg or "11" in creg, f"a Bell pair measures 00 or 11, the page shows: {creg!r}")
    ide.click("#btn-reset")
    ide.wait("window.qr2ide.app.frame.pc === 0", what="reset")


@test
def compile_errors_point_at_the_line(ide):
    ide.open("01_superposicion_y_fase")
    set_source(ide, "qreg q[2];\nh q[0];\ncnot q[0], q[0];\n")
    compile_now(ide)
    info = ide.wait("(t => t.startsWith('✗') && t)(document.getElementById('compile-info').textContent)", what="the error message")
    check("line 3" in info, f"the error should name line 3: {info}")
    set_source(ide, "qreg q[2];\nh q[0];\ncnot q[0], q[1];\n")
    compile_now(ide)
    ide.wait("document.getElementById('compile-info').textContent.startsWith('✓')", what="a clean compile after the fix")


@test
def help_palette_and_engine_drawer(ide):
    ide.open("01_superposicion_y_fase")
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
    ide.open("15_estimacion_de_fase")
    panel = ide.panel()
    panel.wait("!!document.querySelector('#go')", what="the panel's button")
    panel.js("document.querySelector('#go').click()")
    note = panel.wait("(t => t.includes('5/16') && t)(document.getElementById('nota').textContent)", timeout=30, what="the phase estimate")
    panel.close()
    check("0.3125" in note, f"phase estimation of 5/16 should read 0.3125: {note}")


@test
def ibm_connection_form(ide):
    ide.open("02_bell_y_colapso_fantasmal")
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
def ibm_run_local_and_on_device(ide):
    ide.open("02_bell_y_colapso_fantasmal")
    ide.click("#btn-ibm")
    ide.wait("document.querySelectorAll('.ibm-device').length === 2", what="the device cards")
    ide.wait("document.getElementById('ibm-prep').textContent.includes('two-qubit gate')", what="the translation summary")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button")
    check("latest calibration" in ide.text("#ibm-prep"), "the dialog should say the qubits were picked from the calibration")
    ide.click("#ibm-local")
    ide.wait("!!document.querySelector('.ibm-job.open .ibm-hist')", what="the local simulation result")
    check("Simulated here" in ide.text(".ibm-job.open"), "a local run should be labelled as simulated here")
    check("Nothing was sent to IBM" in ide.text(".ibm-job.open"), "a local run should say nothing was sent")
    ide.click("[data-ibm-tab=run]")
    ide.wait("!document.getElementById('ibm-send').disabled", what="the Run button again")
    ide.click("#ibm-send")
    ide.wait("document.querySelector('.ibm-job.open .ibm-chip').textContent === 'Completed'", timeout=15, what="the job completing")
    body = ide.text(".ibm-job.open")
    body = body.replace("\u00a0", " ")
    check("93.9 %" in body and "97.1 %" in body, f"device and model agreement should both be shown: {body[:200]}")
    check(ide.js("document.querySelectorAll('.ibm-job.open .ibm-row').length") == 4, "four outcomes expected")
    check(ide.js("document.querySelectorAll('.ibm-job.open .ibm-row:first-child .ibm-bars > div').length") == 3, "three series per outcome: device, local with noise, ideal")
    ide.click(".ibm-job.open [data-forget]")
    ide.wait("document.querySelectorAll('.ibm-job').length === 1", what="the job leaving the list")
    ide.key("Escape", vk=27)
    ide.wait("document.getElementById('ibm').hidden", what="Escape closing the dialog")


@test
def ibm_refuses_programs_without_measure(ide):
    ide.open("02_bell_y_colapso_fantasmal")
    set_source(ide, "qreg q[1];\nh q[0];\n")
    ide.click("#btn-ibm")
    ide.wait("!!document.querySelector('#ibm-prep .ibm-warn')", what="the explanation")
    check(ide.js("document.getElementById('ibm-send').disabled"), "Run must stay disabled when the program cannot be sent")


@test
def usable_without_a_mouse_or_without_seeing_the_drawings(ide):
    ide.open("02_bell_y_colapso_fantasmal")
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
def fits_small_windows_and_phones(ide):
    inside = """(() => { const W = innerWidth; return [...document.querySelectorAll('header *, .panel-head *, #ibm:not([hidden]) .help-box *')].filter(e => { const r = e.getBoundingClientRect(); return r.width && (r.right > W + 1 || r.left < -1); }).map(e => e.id || e.className || e.tagName).join(', '); })()"""
    try:
        # A small laptop window: everything fits without scrolling the page.
        ide.resize(1024, 700)
        ide.open("02_bell_y_colapso_fantasmal")
        check(ide.js("document.documentElement.scrollHeight <= innerHeight && document.documentElement.scrollWidth <= innerWidth"), "at 1024×700 the page should not scroll")
        check(ide.js(inside) == "", f"at 1024×700 these fall off the window: {ide.js(inside)}")
        # A phone: one column, nothing wider than the screen, the qubits before the editor.
        ide.resize(390, 800)
        ide.open("02_bell_y_colapso_fantasmal")
        ide.wait("document.querySelector('.zone[data-zone=center]').parentElement.firstElementChild.dataset.zone === 'center'", what="the single-column layout")
        check(ide.js("document.documentElement.scrollWidth") <= 390, "on a phone the page must not scroll sideways")
        check(ide.js(inside) == "", f"on a phone these fall off the screen: {ide.js(inside)}")
        qubits, editor = ide.rect("[data-panel=qubits]")[1], ide.rect("[data-panel=editor]")[1]
        check(qubits < editor and qubits < 400, f"the qubits should come first and be visible without scrolling (qubits at {qubits}, editor at {editor})")
        # The run controls stay on screen while reading further down.
        ide.js("scrollTo(0, 600)")
        ide.wait("scrollY > 300", what="the page to scroll")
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
    ide.open("02_bell_y_colapso_fantasmal", mode="lab")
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
    ide.wait("document.querySelectorAll('.ibm-device[data-device]').length === 2", what="the devices")
    ide.js("window.__ibm.delay = 0")
    ide.key("Escape", vk=27)
    # IBM fails: the reason and a way to try again.
    ide.open("02_bell_y_colapso_fantasmal")
    ide.js("window.__ibm.devicesError = 'IBM Quantum is having trouble right now.'")
    ide.click("#btn-ibm")
    ide.wait("!!document.getElementById('ibm-retry')", what="the Try again button")
    check("having trouble" in ide.text("#ibm-devices"), "a failed load should say why")
    ide.js("window.__ibm.devicesError = ''")
    ide.click("#ibm-retry")
    ide.wait("document.querySelectorAll('.ibm-device[data-device]').length === 2", what="the devices after trying again")
    ide.key("Escape", vk=27)
    # An instance without devices, and an empty job list, explain what to do.
    ide.open("02_bell_y_colapso_fantasmal")
    ide.js("window.__ibm.noDevices = true")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('ibm-devices').textContent.includes('No devices in this instance')", what="the no-devices message")
    ide.click("[data-ibm-tab=jobs]")
    ide.wait("document.getElementById('ibm-joblist').textContent.includes('No jobs yet')", what="the empty job list")
    ide.js("window.__ibm.noDevices = false")
    ide.key("Escape", vk=27)
    # The simulator goes away: a notice appears and the run controls switch off; both recover.
    ide.js("window.qr2ide.app.ws.close()")
    check(ide.js("document.getElementById('offline').hidden"), "a short cut should not flash a notice")
    ide.wait("document.getElementById('st-state').dataset.state !== 'off' && document.getElementById('offline').hidden && !document.getElementById('btn-run').disabled", what="the reconnection")
    ide.js("window.__realWS = window.WebSocket; window.WebSocket = function () { const w = { close() {} }; setTimeout(() => w.onclose && w.onclose(), 30); return w; }; window.qr2ide.app.ws.close()")
    ide.wait("!document.getElementById('offline').hidden", what="the lost-connection notice")
    check("Trying again" in ide.text("#offline-text"), "the notice should say it keeps trying")
    check(ide.js("document.getElementById('btn-run').disabled"), "the run controls should be off while disconnected")
    ide.js("window.WebSocket = window.__realWS")
    ide.wait("document.getElementById('offline').hidden && !document.getElementById('btn-run').disabled", what="the notice to go away on reconnection")


@test
def lessons_lead_to_the_next_one(ide):
    ide.open("01_superposicion_y_fase")
    check(ide.js("document.getElementById('next-lesson').hidden"), "the next-lesson strip should wait until the lesson has been run")
    ide.click("#btn-run")
    ide.wait("!document.getElementById('next-lesson').hidden", what="the next-lesson strip after the run")
    check("dos qubits" in ide.text("#next-why"), f"the strip should say why the next lesson follows: {ide.text('#next-why')}")
    check(ide.text("#btn-next-lesson").startswith("Next: 2 · Bell"), f"the button should name lesson 2: {ide.text('#btn-next-lesson')}")
    check("✓" in ide.js("document.getElementById('sel-example').selectedOptions[0].textContent"), "a finished lesson should be ticked in the selector")
    ide.click("#btn-next-lesson")
    ide.wait("document.getElementById('sel-example').value === '02_bell_y_colapso_fantasmal' && !!window.qr2ide.app.compiled", what="lesson 2 to open")
    check(ide.js("document.getElementById('next-lesson').hidden"), "the strip should go away when a lesson opens")
    check(ide.js("location.hash") == "#02_bell_y_colapso_fantasmal", "the address should follow the lesson")
    # The tick survives a reload; the IBM dialog shows the title without it.
    ide.open("01_superposicion_y_fase")
    check("✓" in ide.js("document.getElementById('sel-example').selectedOptions[0].textContent"), "the tick should be remembered")
    ide.click("#btn-ibm")
    ide.wait("document.getElementById('ibm-program').textContent.includes('Superposición')", what="the program title in the IBM dialog")
    check("✓" not in ide.text("#ibm-program"), "the tick is not part of the program's title")
    ide.key("Escape", vk=27)
    # The last lesson closes the tour and points to making a project.
    last = ide.js("window.qr2ide.app.examples[window.qr2ide.app.examples.length - 1].id")
    ide.open(last)
    ide.click("#btn-run")
    ide.wait("!document.getElementById('next-lesson').hidden", what="the closing strip on the last lesson")
    check(ide.text("#btn-next-lesson") == "New project…", "the last lesson should offer to start a project")
    # A project of one's own is not part of the tour.
    ide.js("localStorage.removeItem('oxid-qr2.lessons-done')")


@test
def lessons_in_two_languages(ide):
    ide.open("02_bell_y_colapso_fantasmal", lang="es")
    check("colapso fantasmal" in ide.text("#say"), f"in Spanish the card should be in Spanish: {ide.text('#say')}")
    spanish_code = ide.js("JSON.stringify(window.qr2ide.app.compiled.stats)")
    # Switching the language reopens the same lesson in English, with the same circuit.
    ide.js("(() => { const s = document.getElementById('sel-lang'); s.value = 'en'; s.dispatchEvent(new Event('change')); })()")
    ide.wait("document.getElementById('say').textContent.includes('Bell pairs')", what="the English card")
    ide.wait("!!window.qr2ide.app.compiled && document.getElementById('src').value.includes('LESSON 2')", what="the English source")
    check(ide.js("document.getElementById('sel-example').value") == "02_bell_y_colapso_fantasmal", "the same lesson should stay open")
    check(ide.js("JSON.stringify(window.qr2ide.app.compiled.stats)") == spanish_code, "both versions should compile to the same circuit")
    check("Bell pairs" in ide.js("document.getElementById('sel-example').selectedOptions[0].textContent"), "the selector should list the English title")
    ide.click("#btn-next")
    ide.wait("document.getElementById('say').textContent.includes('two independent qubits')", what="an English breakpoint message")
    # The choice is remembered.
    ide.call("Page.navigate", url=f"{ide.base}/?t={time.time()}#02_bell_y_colapso_fantasmal")
    ide.wait("document.readyState === 'complete' && !!window.qr2ide && !!window.qr2ide.app.compiled", what="the page after a reload")
    check(ide.js("window.qr2ide.app.lang") == "en" and ide.js("document.getElementById('sel-lang').value") == "en", "the language should be remembered")
    check("LESSON 2" in ide.js("document.getElementById('src').value"), "after a reload the lesson should still be in English")
    # Every lesson opens and compiles in English too (untranslated ones fall back to Spanish).
    lessons = ide.js("[...document.querySelectorAll('#sel-example option')].map(o => o.value).filter(v => /^\\d\\d/.test(v))")
    check(len(lessons) == len(glob.glob(os.path.join(ROOT, "crates", "oxid-qr2d", "examples_qr2", "*.es.q*"))), "no lesson should be missing in English")
    for lesson in lessons:
        ide.open(lesson, lang="en")
        check(ide.text("#compile-info").startswith("✓"), f"{lesson} should compile in English: {ide.text('#compile-info')}")
    check(not ide.collect_errors(), f"JavaScript errors while visiting the English lessons: {ide.errors}")
    ide.open("02_bell_y_colapso_fantasmal", lang="es")


def main():
    wanted = sys.argv[1:]
    chosen = [t for t in TESTS if not wanted or any(w in t.__name__ for w in wanted)]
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
