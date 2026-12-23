# What runs on each device

Every lesson as it is written, and the solution of every exercise, translated for the two practice copies. Nothing is sent.

| | IBM `fake_kingston` | IonQ `fake_forte` |
|---|---|---|
| Lessons | 25 of 26 | 23 of 26 |
| Exercises | 34 of 34 | 34 of 34 |

## Lessons

| | IBM `fake_kingston` | IonQ `fake_forte` |
|---|---|---|
| 01_superposition_and_phase | yes | yes: measurements moved to the end (+1 qubit) |
| 02_bell_and_spooky_collapse | yes | yes |
| 03_quantum_teleportation | yes | yes: decisions as controlled gates |
| 04_grover_search | yes | yes |
| 05_qft_waves_of_colour | yes | yes: one bit per measurement, measurements moved to the end (+8 qubits) |
| 06_mps_60_qubits | yes | **no**: The program needs 60 qubits and fake_forte has 36. |
| 06b_clifford_200_qubits | **no**: The program needs 200 qubits and this device has 156. | **no**: The program needs 200 qubits and fake_forte has 36. |
| 07_shor_n15_pure_gates | yes | yes |
| 08_hello_form | yes | yes |
| 09_rsa_cracker | yes | yes: decisions as controlled gates (+7 qubits) |
| 10_post_quantum | yes: measured at the end | yes: measured at the end |
| 11_rsa_vault | yes | **no**: Written without decisions, the program needs 58 qubits (27 of them keep measured values) and fake_forte has 36 |
| 12_openqasm_common_language | yes | yes: decisions as controlled gates |
| 12b_from_qr2_to_openqasm | yes | yes: decisions as controlled gates (+2 qubits) |
| 13_run_time_control | yes: loops written out, `int` worked out, one bit per measurement | yes: loops written out, `int` worked out, one bit per measurement, decisions as controlled gates (+30 qubits) |
| 14_noise_and_correction | yes: `int` worked out, one bit per measurement | yes: `int` worked out, one bit per measurement, decisions as controlled gates (+7 qubits) |
| 14b_surface_code | yes | yes: one bit per measurement |
| 15_phase_estimation | yes | yes |
| 16_bb84_key_distribution | yes | yes: one bit per measurement, decisions as controlled gates (+2 qubits) |
| 17_trotter_spin_chain | yes | yes |
| 18_qaoa_maxcut | yes | yes |
| 19_vqe_hydrogen | yes | yes |
| 20_lattices_and_lwe | yes | yes |
| 21_mini_ml_kem | yes | yes |
| 22_hash_signatures | yes | yes |
| 23_grover_against_aes | yes | yes |

## Exercises

| | IBM `fake_kingston` | IonQ `fake_forte` |
|---|---|---|
| 101_flip | yes: measured at the end | yes: measured at the end |
| 102_plus | yes: measured at the end | yes: measured at the end |
| 103_minus | yes: measured at the end | yes: measured at the end |
| 104_circular | yes: measured at the end | yes: measured at the end |
| 105_one_in_four | yes: measured at the end | yes: measured at the end |
| 106_z_from_x | yes: measured at the end | yes: measured at the end |
| 107_h_from_turns | yes: measured at the end | yes: measured at the end |
| 108_undo | yes: measured at the end | yes: measured at the end |
| 201_bell | yes: measured at the end | yes: measured at the end |
| 202_singlet | yes: measured at the end | yes: measured at the end |
| 203_ghz | yes: measured at the end | yes: measured at the end |
| 204_three_of_four | yes: measured at the end | yes: measured at the end |
| 205_w | yes: measured at the end | yes: measured at the end |
| 206_swap | yes: measured at the end | yes: measured at the end |
| 207_cz | yes: measured at the end | yes: measured at the end |
| 208_fredkin | yes: measured at the end | yes: measured at the end |
| 301_plus_or_minus | yes | yes |
| 302_four_bells | yes | yes |
| 303_parity | yes | yes |
| 304_clean_up | yes | yes: decisions as controlled gates (+1 qubit) |
| 401_superdense | yes | yes |
| 402_teleport | yes | yes: decisions as controlled gates |
| 501_mark | yes: measured at the end | yes: measured at the end |
| 502_deutsch | yes | yes |
| 503_secret | yes | yes |
| 504_diffuser | yes: measured at the end | yes: measured at the end |
| 505_grover | yes | yes |
| 506_qft | yes: measured at the end | yes: measured at the end |
| 507_phase_estimation | yes | yes |
| 601_bit_flip | yes: measured at the end | yes: measured at the end |
| 602_phase_flip | yes: measured at the end | yes: measured at the end |
| 701_write_openqasm | yes: measured at the end | yes: measured at the end |
| 702_read_openqasm | yes: measured at the end | yes: measured at the end |
| 703_decide_in_openqasm | yes | yes: decisions as controlled gates |

Written by `UPDATE_DEVICES=1 ALL_LESSONS=1 cargo test --release -p oxid-qr2d --test lessons_on_devices table_of`; the tests check that it is still true.
