// Stand-in for IonQ Quantum Cloud, used by the UI tests and the tutorial
// screenshots. Every request to /api/ionq/ is answered here, inside the page:
// nothing reaches the local server's IonQ code or IonQ. Like ibm_mock.js.
(() => {
  const state = { connected: '__MODE__' === 'connected', jobs: [], sent: 0 };
  const stored_in = '~/.config/oxid-qr2/ionq.json';
  const forte = { one: 0.0002666666666666667, two: 0.004949333333333333, readout: 0 }, aria = { one: 0.0005, two: 0.0133, readout: 0 };
  const simulator = (name, about, qubits, rates) => ({ name, about, qubits, rates, kind: 'simulator', online: true, status: 'available' });
  const simulators = [
    simulator('ideal', 'exact', 29, null),
    simulator('forte-1', 'noisy', 29, forte),
    simulator('forte-enterprise-1', 'noisy', 29, null),
    simulator('aria-1', 'machine retired', 25, aria),
    simulator('aria-2', 'machine retired', 25, { one: 0.0006573333333333333, two: 0.01856, readout: 0 }),
  ];
  const practice = [
    { name: 'fake_forte', about: 'copy of Forte 1', qubits: 36, rates: forte, kind: 'practice', online: true, status: 'practice' },
    { name: 'fake_aria', about: 'copy of Aria 1', qubits: 25, rates: aria, kind: 'practice', online: true, status: 'practice' },
  ];
  const machines = [
    { name: 'qpu.forte-1', about: 'trapped ions', kind: 'qpu', qubits: 36, rates: forte, online: true, available: false, sends: false, status: 'unavailable', degraded: false, queue_seconds: 94637 },
    { name: 'qpu.forte-enterprise-1', about: 'trapped ions', kind: 'qpu', qubits: 36, rates: null, online: true, available: true, sends: false, status: 'available', degraded: false, queue_seconds: 22033 },
  ];
  const circuit = '{"gateset": "native", "qubits": 2, "circuit": [\n  {"gate":"gpi2","phase":0.25,"target":0},\n  {"gate":"gpi2","phase":0.25,"target":1},\n  {"angle":0.25,"gate":"zz","targets":[0,1]},\n  {"gate":"gpi2","phase":0.0,"target":1}\n]}';
  const row = (bits, device, model, ideal) => ({ bits, device, model, ideal, cregs: [{ name: 'c', value: parseInt(bits, 2) }] });
  const rates = (name) => [...simulators, ...practice, ...machines].find((d) => d.name === name).rates;
  const job = (id, body) => ({
    id, title: body.title, backend: body.backend, shots: body.shots, created: new Date().toISOString(), practice: /^fake_/.test(body.backend),
    status: body.local ? 'Simulated' : 'Queued', final: !!body.local, local: !!body.local, error: null, native: true, seed: null, rates: rates(body.backend),
    qpu: /^qpu/.test(body.backend) && !body.local, debiased: !!body.accepted && !!body.debias, estimated: body.accepted || null, cost: null,
    has_counts: false, has_ideal: true, has_model: !!rates(body.backend), hidden_rows: 0, one_qubit_gates: 3,
    rows: [row('00', 0, 515, 514), row('11', 0, 504, 510), row('10', 0, 3, 0), row('01', 0, 2, 0)],
    fidelity: null, model_fidelity: 0.995, model_vs_device: null, qubits: 2, two_qubit_gates: 1, two_qubit_depth: 1,
  });
  // A sweep: per value, the share of `11` follows sin²(θ/2), as for `ry(θ)` and a cnot.
  const points = (body, device) => body.sweep.values.map((value) => {
    const n = body.shots, ideal = Math.round(n * Math.sin(value / 2) ** 2), model = Math.round(ideal * 0.99);
    return { value, has_ideal: true, has_model: true, has_counts: device, fidelity: device ? 0.996 : null, rows: [row('11', device ? model : 0, model, ideal), row('00', device ? n - model : 0, n - model, n - ideal)] };
  });
  const finish = (j) => j.sweep ? Object.assign(j, { status: 'Completed', final: true, has_counts: true, sweep: { name: j.sweep.name, points: points({ shots: j.shots, sweep: { values: j.sweep.points.map((p) => p.value) } }, true) } }) : Object.assign(j, {
    status: 'Completed', final: true, has_counts: true, fidelity: 0.991, model_vs_device: 0.998, seed: 481516,
    rows: [row('00', 498, 515, 514), row('11', 517, 504, 510), row('10', 5, 3, 0), row('01', 4, 2, 0)],
  });
  const price = (body) => ({ value: 0.01 * body.shots + (body.debias ? 5 : 0), unit: 'usd', seconds: 2.4, queue_seconds: 22033 });
  state.sends = (on) => machines.forEach((m) => { m.sends = on; });
  const fail = (error) => ({ ok: false, error });
  const ok = (value) => ({ ok: true, value });

  function answer(path, method, body) {
    const status = () => (state.connected ? { connected: true, key_hint: 'x9Z8', key_name: 'Example key', stored_in } : { connected: false, stored_in });
    if (path === 'status') return ok(status());
    if (path === 'connect') {
      if (String(body.api_key).length < 16) return fail('That does not look like an IonQ API key: it is longer and has no spaces. Copy it again from IonQ Quantum Cloud.');
      state.connected = true;
      return ok(status());
    }
    if (path === 'disconnect') { state.connected = false; return ok(status()); }
    // Tests can set `__ionq.devicesError` to see that state.
    if (path === 'devices' && state.devicesError) return fail(state.devicesError);
    if (path === 'devices') return ok({ devices: state.connected ? [...simulators, ...practice, ...machines] : practice });
    if (path === 'prepare') {
      // As the server: decisions on measured bits become controlled gates, a loop
      // on them with no limit is written out some times, and a program that measures
      // nothing is measured at the end. Too many decisions cannot be written out.
      if (/int\s+ones/.test(body.source)) return fail('Line 1: the program decides on more than 16 measured bits in all, too many to write the paths out for a device. Where a measured bit only flips or turns a qubit, a controlled gate before measuring does the same and decides nothing: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`.');
      if (/int\s+tries/.test(body.source) && (body.rounds ?? 8) > 5) return fail('Line 1: the program decides on more than 16 measured bits in all, too many to write the paths out for a device. Where a measured bit only flips or turns a qubit, a controlled gate before measuring does the same: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`. With the loop written out 5 times, it fits.');
      const cut = /while\s*\(/.test(body.source) ? body.rounds ?? 8 : null;
      const loop = cut ? [`The \`while\` on line 1 has no limit of its own, and a device needs one: it was written out ${cut} times. A run that needs more leaves the loop there, with the bits it has, so the results differ a little from the program's.`] : [];
      // Measured in the middle: at the end if there is a qubit left for it.
      const middle = !cut && /measure[^;]*;\s*(h|x) /.test(body.source) && !/if\s*\(/.test(body.source), room = !/q\[29\]/.test(body.source);
      const rewrites = [...loop, ...(middle && room ? ['The measurements in the middle were moved to the end (deferred measurement): 1 more qubit keeps a measured value, and it takes about 1 more two-qubit gate before routing.'] : []), ...(/measure/.test(body.source) ? [] : ['The program measures nothing, so every qubit is measured at the end, into a new register `meas`.']), ...(/if\s*\(/.test(body.source) ? ['The decisions on measured bits became controlled gates (deferred measurement): the measured qubits themselves keep their values, and it takes about 2 more two-qubit gates before routing.'] : [])];
      const r = rates(body.backend);
      const params = [...body.source.matchAll(/param\s+(\w+)\s*=\s*([-\d.]+)/g)].map((m) => ({ name: m[1], value: body.params?.[m[1]] ?? +m[2] }));
      return ok({ backend: body.backend, params, estimate: { two_qubit_gates: 1, survival: (1 - (r?.two ?? 0.005)), noise: false, useful_limit: 900, typical: !r }, qubits: 2, one_qubit_gates: 3, two_qubit_gates: 1, two_qubit_depth: 1, two_qubit_name: /aria/.test(body.backend) ? 'ms' : 'zz', mid_measurements: middle && !room, circuit, rewrites, cut_rounds: cut, most_rounds: 16, extra_qubits: middle && room ? 1 : 0, extra_two_qubit_gates: rewrites.length > 0 && /if\s*\(/.test(body.source) ? 2 : 0, rates: rates(body.backend), has_model: !!rates(body.backend), params: [...body.source.matchAll(/param\s+(\w+)\s*=\s*([-\d.]+)/g)].map((m) => ({ name: m[1], value: body.params?.[m[1]] ?? +m[2] })) });
    }
    if (path === 'estimate') { state.lastEstimate = body; return ok(price(body)); }
    if (path === 'jobs' && method === 'GET') return ok(state.jobs);
    if (path === 'stop') { state.stop?.(body.ticket); return ok({ stopped: true }); }
    if (path === 'jobs') {
      // As the server: turned off (tests turn it on with `__ionq.sends(true)`), and never without the price accepted.
      const machine = machines.find((d) => d.name === body.backend);
      if (machine && !body.local && !(machine.sends && body.accepted?.value === price(body).value)) throw new Error('the page tried to send a job to a quantum computer');
      state.lastBody = body;
      if (body.sweep && machine) return fail('A sweep goes to the simulators.');
      const made = job((body.local ? 'local-' : 'example') + (++state.sent), body);
      if (body.sweep) made.sweep = { name: body.sweep.name, points: points(body, false) };
      state.jobs.unshift(made);
      return ok(made);
    }
    const [, id, action] = path.split('/');
    const found = state.jobs.find((j) => j.id === decodeURIComponent(id));
    if (!found) return fail('That job is not in the local history.');
    // Every outcome, for the program's form.
    if (action === 'outcomes') return ok({ id: found.id, backend: found.backend, local: !!found.local, shots: found.shots, has_counts: !found.local && !!found.has_counts,
      outcomes: (found.rows || []).map((r) => ({ bits: r.bits, cregs: Object.fromEntries(r.cregs.map((c) => [c.name, c.value])), device: r.device, model: r.model, ideal: r.ideal })) });
    if (action === 'forget') { state.jobs = state.jobs.filter((j) => j !== found); return ok(state.jobs); }
    if (action === 'cancel') return ok(Object.assign(found, { status: 'Cancelling', final: false }));
    if (found.status === 'Cancelling') return ok(Object.assign(found, { status: 'Cancelled', final: true }));
    return ok(found.final ? found : finish(found)); // the first status check completes the job
  }

  const next = window.fetch.bind(window);
  window.__ionq = state;
  window.fetch = (input, init = {}) => {
    const url = String(input.url || input), at = url.indexOf('/api/ionq/');
    if (at < 0) return next(input, init);
    const reply = (value) => new Response(JSON.stringify(value), { status: 200, headers: { 'Content-Type': 'application/json' } });
    // `__ionq.slow`: a job takes forever, until it is stopped.
    if (state.slow && url.endsWith('/api/ionq/jobs') && init.body) {
      const { ticket } = JSON.parse(init.body);
      return new Promise((done) => { state.stop = (which) => { if (which === ticket) done(reply(fail('Stopped. Nothing was sent to IonQ.'))); }; });
    }
    return Promise.resolve(reply(answer(url.slice(at + 10), (init.method || 'GET').toUpperCase(), init.body ? JSON.parse(init.body) : {})));
  };
})();
