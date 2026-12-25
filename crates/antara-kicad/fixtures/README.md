# Fixtures

| Directory | Source | Licence |
| --- | --- | --- |
| `esp32-poe` | [OLIMEX/ESP32-POE](https://github.com/OLIMEX/ESP32-POE) at `a48aefca61`, revisions M1 and M2, renamed | Apache-2.0 (hardware) |
| `esp32-gateway` | [OLIMEX/ESP32-GATEWAY](https://github.com/OLIMEX/ESP32-GATEWAY) at `d45c9bc812`, board revision B as published, and the same after `kicad-cli pcb upgrade` with KiCad 10.0.9 | Apache-2.0 (hardware) |
| `probe` | Made for Antara by `generate.py`: every orientation, wires that meet with and without junctions, name clashes, hidden power pins, buses, and a sheet used twice | MIT OR Apache-2.0 |

Each `.nets` file holds the nets that KiCad finds in the schematic beside it, one per line: name, tab, pins. `scripts/netlists.sh` writes them with `kicad-cli`, so they never come from Antara itself. The current ones are from KiCad 10.0.9.
