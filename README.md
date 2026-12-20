# tutti-plugin

Using audio plugins from a Rust host: finding them, describing them safely, and remembering what was found.

Built on the format bindings in [tutti-plugin-formats](https://github.com/tutti-audio/tutti-plugin-formats)
(`tutti-clap`, `tutti-vst3`).

| Crate | What it is |
|---|---|
| `tutti-plugin-db` | The plugin database: plain records of plugin files, what each holds, and what failed. Pure data, `serde` behind a feature. |
| `tutti-plugin-scan` | Finding plugin files, deciding what to scan, judging a scan's result, and the crash sentinel. |
| `tutti-plugin-probe` | Describing plugins out of process, with time limits, so a crashing plugin cannot take the host down. |

Status: under construction.

## Licence

MIT or Apache-2.0, at your option.
