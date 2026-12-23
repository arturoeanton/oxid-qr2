// Stand-in for IBM Quantum, used by the UI tests and the tutorial screenshots.
// Every request to /api/ibm/ is answered here, inside the page: nothing
// reaches the local server's IBM code, IBM, or a real device.
(() => {
  const mode = '__MODE__'; // 'connected' | 'disconnected'
  const state = { connected: mode === 'connected', jobs: [], sent: 0 };
  const account = { key_hint: 'a1B2', instance: '1234abcd', region: 'us', stored_in: '~/.config/oxid-qr2/ibm.json' };
  const devices = [
    { name: 'ibm_example_a', qubits: 156, processor: 'Heron r2', online: true, queue: 0, status: 'online', reason: '', two_qubit_error: 0.0025, readout_error: 0.0107 },
    { name: 'ibm_example_b', qubits: 156, processor: 'Heron r2', online: true, queue: 34, status: 'online', reason: '', two_qubit_error: 0.0018, readout_error: 0.0101 },
  ];
  const practice = [
    { name: 'fake_example', qubits: 156, processor: 'Heron r2', online: true, queue: 0, status: 'practice', reason: '', two_qubit_error: 0.0024, readout_error: 0.0109, practice: true, based_on: 'ibm_example_a', taken: '2026-12-22T17:26:40Z' },
  ];
  const circuit = 'OPENQASM 3.0;\ninclude "stdgates.inc";\nbit[2] c;\nrz(1.570796326795) $0;\nsx $0;\nrz(1.570796326795) $0;\nrz(1.570796326795) $1;\nsx $1;\nrz(1.570796326795) $1;\ncz $0, $1;\nrz(1.570796326795) $1;\nsx $1;\nrz(1.570796326795) $1;\nc[0] = measure $0;\nc[1] = measure $1;\n';
  const row = (bits, device, model, ideal) => ({ bits, device, model, ideal, cregs: [{ name: 'c', value: parseInt(bits, 2) }] });
  // A program that measures one bit after `ry(theta)` (lesson 8): sin²(θ/2) of ones.
  const oneBit = (body) => {
    if (!/creg\s+\w+\[1\]/.test(body.source || '')) return null;
    const theta = body.params?.theta ?? +(/param\s+theta\s*=\s*([-\d.]+)/.exec(body.source)?.[1] ?? 1), n = body.shots || 1024;
    const ideal = Math.round(n * Math.sin(theta / 2) ** 2), model = Math.round(n * (0.97 * Math.sin(theta / 2) ** 2 + 0.015));
    return [row('1', 0, model, ideal), row('0', 0, n - model, n - ideal)];
  };
  const job = (id, body, local) => ({
    id, title: body.title, backend: body.backend, shots: body.shots, max_seconds: local ? null : body.max_seconds, used_seconds: null, estimated_seconds: local ? null : 2.5, mitigation: local ? [] : [body.mitigation?.twirling && 'twirling of gates and readouts', body.mitigation?.dd && 'dynamical decoupling (XpXm)'].filter(Boolean), created: new Date().toISOString(),
    status: local ? 'Simulated' : 'Queued', final: !!local, local: !!local, error: null,
    has_counts: false, has_ideal: true, has_model: true, model_calibrated: true, hidden_rows: 0,
    rows: oneBit(body) || [row('00', 0, 515, 514), row('11', 0, 480, 510), row('10', 0, 15, 0), row('01', 0, 14, 0)],
    fidelity: null, model_fidelity: 0.971, model_vs_device: null, model_rates: { two_qubit: 0.0025, readout: 0.0107 },
    qubits: 2, physical: [24, 23], two_qubit_gates: 1, fractional_gates: 0, two_qubit_depth: 1, swaps: 0,
  });
  // Expectation values: the exact value, the local model, and (once finished) the device.
  const values = (body) => {
    const lines = String(body.observables).split('\n').map((l) => l.split('#')[0].trim()).filter(Boolean);
    const m = body.mitigation || {};
    return { corrections: [m.trex && 'readout correction from the calibration', m.zne && 'zero-noise extrapolation (each cz ×1, ×3, ×5, straight line)'].filter(Boolean),
      rows: lines.map((observable, k) => ({ observable, exact: k % 2 ? 0 : 1, model: k % 2 ? 0.004 : 0.962, corrected: m.trex || m.zne ? (k % 2 ? 0.002 : 0.996) : null, device: null, std: null })) };
  };
  // A sweep: per value, the share of `11` follows sin²(θ/2), as for `ry(θ)` and a cnot.
  const sweepPoints = (body) => body.sweep.values.map((v) => {
    const p11 = Math.sin(v / 2) ** 2, n = body.shots, ideal11 = Math.round(n * p11), model11 = Math.round(n * (0.97 * p11 + 0.015));
    const point = { value: v, rows: [row('00', 0, n - model11 - 10, n - ideal11), row('11', 0, model11, ideal11), row('01', 0, 10, 0)], has_counts: false, has_model: true, fidelity: null };
    if (body.observables) point.estimator = { corrections: [], rows: values(body).rows.map((r, k) => ({ ...r, exact: k ? Math.cos(v) : 1, model: k ? 0.96 * Math.cos(v) : 0.97, corrected: body.mitigation?.trex ? (k ? 0.99 * Math.cos(v) : 0.995) : null })) };
    return point;
  });
  const finishSweep = (j) => Object.assign(j, {
    status: 'Completed', final: true, used_seconds: 5, has_counts: !j.estimator,
    sweep: { ...j.sweep, points: j.sweep.points.map((p) => p.estimator
      ? { ...p, estimator: { ...p.estimator, rows: p.estimator.rows.map((r) => ({ ...r, device: 0.93 * r.exact, std: 0.02 })) } }
      : { ...p, has_counts: true, fidelity: 0.95, rows: p.rows.map((r) => ({ ...r, device: Math.round(r.model * 0.97 + (r.bits === '01' ? 12 : 0)) })) }) },
  });
  const finish = (j) => j.sweep ? finishSweep(j) : j.estimator ? Object.assign(j, {
    status: 'Completed', final: true, used_seconds: 4,
    estimator: { ...j.estimator, rows: j.estimator.rows.map((r) => ({ ...r, device: r.exact ? 0.951 : -0.012, std: 0.011 })) },
  }) : Object.assign(j, {
    status: 'Completed', final: true, has_counts: true, fidelity: 0.939, model_vs_device: 0.993, used_seconds: 3,
    rows: [row('00', 474, 515, 514), row('11', 488, 480, 510), row('10', 34, 15, 0), row('01', 28, 14, 0)],
  });
  const fail = (error) => ({ ok: false, error });
  const ok = (value) => ({ ok: true, value });

  function answer(path, method, body) {
    const status = () => (state.connected ? { connected: true, ...account } : { connected: false, stored_in: account.stored_in });
    if (path === 'status') return ok(status());
    if (path === 'connect') {
      if (!String(body.crn).startsWith('crn:')) return fail('The instance CRN starts with `crn:`. Copy it from the Instances page of IBM Quantum Platform.');
      if (String(body.api_key).length !== 44) return fail('IBM did not accept the API key. Check that you copied all 44 characters.');
      state.connected = true;
      return ok(status());
    }
    if (path === 'disconnect') { state.connected = false; return ok(status()); }
    const fake = /^fake_/.test(body?.backend || '');
    // Practice copies need no account; everything else does.
    if (!state.connected && path === 'devices') return ok({ devices: practice, usage: null });
    if (!state.connected && !fake && !(path === 'jobs' && method === 'GET')) return fail('Connect your IBM Quantum account first.');
    if (fake && path === 'jobs' && !body.local) return fail(`${body.backend} is a practice copy of a real device: it can only be simulated here.`);
    // Tests can set `__ibm.devicesError` (a message) or `__ibm.noDevices` to see those states.
    if (path === 'devices' && state.devicesError) return fail(state.devicesError);
    if (path === 'devices' && state.noDevices) return ok({ devices: [], usage: { used_seconds: 0, limit_seconds: 600, limit_reached: false } });
    if (path === 'devices') return ok({ devices: [...devices, ...practice], usage: { used_seconds: 12, limit_seconds: 600, limit_reached: false } });
    if (path === 'prepare') {
      state.lastPrepare = body;
      // As the server: a loop on measured bits with no limit is written out some times, too many decisions cannot be written out,
      // and a program that measures nothing is measured at the end.
      if (!body.estimator && /int\s+ones/.test(body.source)) return fail('Line 1: the program decides on more than 16 measured bits in all, too many to write the paths out for a device. Where a measured bit only flips or turns a qubit, a controlled gate before measuring does the same and decides nothing: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`.');
      if (/int\s+tries/.test(body.source) && (body.rounds ?? 8) > 5) return fail('Line 1: the program decides on more than 16 measured bits in all, too many to write the paths out for a device. Where a measured bit only flips or turns a qubit, a controlled gate before measuring does the same: `cnot q[0], q[1];` instead of `if (c[0] == 1) x q[1];`. With the loop written out 5 times, it fits.');
      const cut = !body.estimator && /while\s*\(/.test(body.source) ? body.rounds ?? 8 : null;
      const rewrites = !body.estimator && !/measure/.test(body.source) ? ['The program measures nothing, so every qubit is measured at the end, into a new register `meas`.'] : [];
      if (cut) rewrites.unshift(`The \`while\` on line 1 has no limit of its own, and a device needs one: it was written out ${cut} times. A run that needs more leaves the loop there, with the bits it has, so the results differ a little from the program's.`);
      if (body.estimator && /if\s*\(/.test(body.source)) return fail('Expectation values need a circuit that measures only at the end and decides nothing while it runs: its final measurements are left out, and the observables are measured instead. Choose Measured counts, where such a program is rewritten for the device.');
      // A controlled rotation (`ctrl(…) ry`) is where `rzz` saves a gate.
      const params = [...body.source.matchAll(/param\s+(\w+)\s*=\s*([-\d.]+)/g)].map((m) => ({ name: m[1], value: body.params?.[m[1]] ?? +m[2] }));
      const rotates = /ctrl\([^)]*\)\s*r[xyz]|cphase|crz/.test(body.source), frac = body.fractional && rotates && !/if\s*\(/.test(body.source);
      const known = [...devices, ...practice].find((d) => d.name === body.backend);
      return ok({ estimate: { two_qubit_gates: 1, survival: (1 - known.two_qubit_error) * (1 - known.readout_error) ** 2, noise: false, useful_limit: 1800, typical: false }, qubits: 2, physical: [24, 23], two_qubit_gates: rotates && !frac ? 2 : 1, fractional_gates: frac ? 1 : 0, fractional_offered: true, params, two_qubit_depth: 1, swaps: 0, one_qubit_pulses: 4, conditionals: /if\s*\(/.test(body.source) ? 2 : 0, qasm: circuit.replaceAll('$0', '$24').replaceAll('$1', '$23'), rewrites, cut_rounds: cut, most_rounds: 16, extra_qubits: 0, extra_two_qubit_gates: 0,
        quality: { cz_error: 0.0016, readout_error: 0.0038, device_cz_error: 0.0025, device_readout_error: 0.0107, calibrated: new Date(Date.now() - 3 * 3600e3).toISOString() } });
    }
    if (path === 'jobs' && method === 'GET') return ok(state.jobs);
    if (path === 'stop') { state.stop?.(body.ticket); return ok({ stopped: true }); }
    if (path === 'jobs') {
      if (!(body.max_seconds >= 1 && body.max_seconds <= 10800)) return fail('The time limit must be between 1 and 10800 seconds.');
      state.lastBody = body;
      if (body.observables && !body.observables.trim().split('\n').every((l) => /^[\s\dIXYZ.*+-]*$/.test(l))) return fail('Observable on line 1: use the letters I, X, Y and Z');
      const made = job((body.local ? 'local-' : 'example') + (++state.sent), body, body.local);
      if (body.observables) made.estimator = values(body);
      if (body.sweep) {
        if (!(body.sweep.values.length >= 2 && body.sweep.values.length <= 25)) return fail('A sweep takes between 2 and 25 values.');
        made.sweep = { name: body.sweep.name, points: sweepPoints(body) };
        if (made.estimator) made.estimator.rows = [];
        made.has_counts = false;
      }
      state.jobs.unshift(made);
      return ok(made);
    }
    // Jobs at IBM: two made with Qiskit, and the ones sent from here.
    const elsewhere = [
      { id: 'qiskit-job-1', backend: 'ibm_example_a', created: new Date(Date.now() - 3600e3).toISOString(), program: 'sampler', status: 'Completed', used_seconds: 2, reason: null, importable: true },
      { id: 'qiskit-job-2', backend: 'ibm_example_a', created: new Date(Date.now() - 7200e3).toISOString(), program: 'estimator', status: 'Completed', used_seconds: 4, reason: null, importable: true },
      { id: 'runner-job', backend: 'ibm_example_a', created: new Date(Date.now() - 9000e3).toISOString(), program: 'circuit-runner', status: 'Completed', used_seconds: 1, reason: null, importable: false },
    ];
    if (path.startsWith('remote/')) {
      const all = [...state.jobs.filter((j) => !j.local).map((j) => ({ id: j.id, backend: j.backend, created: j.created, program: j.estimator ? 'estimator' : 'sampler', status: j.status, used_seconds: j.used_seconds, importable: true })), ...elsewhere];
      return ok({ jobs: all.map((j) => ({ ...j, known: state.jobs.some((k) => k.id === j.id) })), count: all.length, offset: 0, limit: 20 });
    }
    if (path === 'jobs/qiskit-job-1/import') {
      const made = { id: 'qiskit-job-1', title: 'Sampler job made elsewhere', backend: 'ibm_example_a', created: elsewhere[0].created, shots: 1000, status: 'Completed', final: true, error: null, imported: true,
        qubits: 2, physical: [12, 13], two_qubit_gates: 1, fractional_gates: 0, two_qubit_depth: 0, swaps: 0, has_ideal: true, has_counts: true, has_model: false, local: false,
        rows: [row('00', 488, 0, 500), row('11', 476, 0, 500), row('01', 21, 0, 0), row('10', 15, 0, 0)], hidden_rows: 0, fidelity: 0.982, used_seconds: 2, mitigation: [] };
      state.jobs.unshift(made);
      return ok(made);
    }
    if (path === 'jobs/qiskit-job-2/import') return fail('The observables of this job are in a form this version does not read.');
    const [, id, action] = path.split('/');
    const found = state.jobs.find((j) => j.id === decodeURIComponent(id));
    if (!found) return fail('That job is not in the list any more.');
    // Every outcome, for the program's form.
    if (action === 'outcomes') return ok({ id: found.id, backend: found.backend, local: !!found.local, shots: found.shots, has_counts: !found.local && !!found.has_counts,
      outcomes: (found.rows || []).map((r) => ({ bits: r.bits, cregs: Object.fromEntries(r.cregs.map((c) => [c.name, c.value])), device: r.device, model: r.model, ideal: r.ideal })) });
    if (action === 'forget') { state.jobs = state.jobs.filter((j) => j !== found); return ok(state.jobs); }
    if (action === 'cancel') return ok(Object.assign(found, { status: 'Cancelling', final: false }));
    if (found.status === 'Cancelling') return ok(Object.assign(found, { status: 'Cancelled', final: true }));
    return ok(found.final ? found : finish(found)); // the first status check completes the job
  }

  const real = window.fetch.bind(window);
  window.__ibm = state;
  window.fetch = (input, init = {}) => {
    const url = String(input.url || input);
    const at = url.indexOf('/api/ibm/');
    if (at < 0) return real(input, init);
    // `__ibm.translate`: this computer's own server translates, for its practice
    // copy of a real device. It needs no account and sends nothing.
    const path = url.slice(at + 9);
    if (state.translate && ['prepare', 'progress', 'stop'].includes(path)) {
      const body = JSON.parse(init.body);
      return real(input, { ...init, body: JSON.stringify({ ...body, backend: 'fake_kingston' }) });
    }
    // `__ibm.slow`: a job takes forever, until it is stopped.
    if (state.slow && url.endsWith('/api/ibm/jobs') && init.body) {
      const { ticket } = JSON.parse(init.body);
      return new Promise((done) => { state.stop = (which) => { if (which === ticket) done(new Response(JSON.stringify(fail('Stopped. Nothing was sent to IBM.')), { status: 200 })); }; });
    }
    const reply = answer(url.slice(at + 9), (init.method || 'GET').toUpperCase(), init.body ? JSON.parse(init.body) : {});
    // `__ibm.delay` (ms) holds every answer back, so loading states can be seen.
    const response = () => new Response(JSON.stringify(reply), { status: 200, headers: { 'Content-Type': 'application/json' } });
    return state.delay ? new Promise((done) => setTimeout(() => done(response()), state.delay)) : Promise.resolve(response());
  };
})();
