#!/usr/bin/env python3
"""Generate docs/site/materials.html directly from docs/plan/materials_basis_v1.csv."""

import csv
import html
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CSV_PATH = ROOT / "docs" / "plan" / "materials_basis_v1.csv"
OUT_PATH = ROOT / "docs" / "site" / "materials.html"

RAW_IDS = (
    set(range(1, 9))
    | set(range(16, 20))
    | set(range(21, 24))
    | set(range(25, 32))
    | set(range(33, 39))
    | {40}
    | set(range(41, 49))
    | {57, 59, 60}
    | set(range(61, 75))
    | set(range(77, 81))
)


def main() -> None:
    rows = []
    groups: dict[str, str] = {}
    with CSV_PATH.open(newline="", encoding="utf-8") as f:
        for r in csv.DictReader(f):
            rows.append(r)
            groups[r["group_no"]] = r["group_name"]

    group_options = "\n".join(
        f'          <option value="{html.escape(gno)}">Group {html.escape(gno)}: {html.escape(gname)}</option>'
        for gno, gname in sorted(groups.items(), key=lambda x: int(x[0]))
    )

    tr_lines = []
    for r in rows:
        mid = int(r["id"])
        is_raw = mid in RAW_IDS
        origin = "raw" if is_raw else "made"
        badge = '<span class="badge-raw">RAW</span>' if is_raw else '<span class="badge-made">MADE</span>'
        search_blob = html.escape(f"{r['id']} {r['dev_name']} {r['group_name']} {origin}".lower())
        tr_lines.append(
            f'          <tr data-group="{html.escape(r["group_no"])}" data-origin="{origin}" data-search="{search_blob}">'
            f'<td><code>{html.escape(r["id"])}</code></td>'
            f'<td>{html.escape(r["dev_name"])}</td>'
            f'<td>{badge}</td>'
            f'<td>{html.escape(r["density_g_cm3"])}</td>'
            f'<td>{html.escape(r["hardness_mohs"])}</td>'
            f'<td>{html.escape(r["brittleness_0_1"])}</td>'
            f'<td>{html.escape(r["tensile_mpa"])}</td>'
            f'<td>{html.escape(r["thermal_ceiling_k"])}</td>'
            f'<td>{html.escape(r["combustion_mj_kg"])}</td>'
            f'<td>{html.escape(r["thermal_cond_w_mk"])}</td>'
            f'<td>{html.escape(r["log10_elec_cond_s_m"])}</td>'
            f'<td>{html.escape(r["bandgap_ev"])}</td>'
            f'<td>{html.escape(r["optical_clarity_0_1"])}</td>'
            f'<td>{html.escape(r["magnetic_index_0_9"])}</td>'
            f'<td>{html.escape(r["rx_polarity"])}</td>'
            f'<td>{html.escape(r["bio_utility"])}</td>'
            f"</tr>"
        )

    tbody_html = "\n".join(tr_lines)
    doc = f"""<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>200-Material Basis — Twelve Humans Documentation</title>
  <link rel="stylesheet" href="assets/style.css">
</head>
<body>
  <header class="topbar">
    <div class="topbar-inner">
      <a class="brand" href="index.html">
        <span class="brand-dot" aria-hidden="true"></span>
        <span>Twelve Humans</span>
        <span class="brand-tag">RUST 2024 · APPLE SILICON</span>
      </a>
      <nav class="top-nav" aria-label="Primary">
        <a href="index.html">Quick Starts</a>
        <a href="learn.html">Learn</a>
        <a href="guides.html">Guides</a>
        <a href="reference.html">Reference</a>
        <a href="materials.html" class="active">200 Materials</a>
      </nav>
    </div>
    <div class="telemetry-strip">
      <div class="telemetry-strip-inner">
        <span>SOURCE: <strong>docs/plan/materials_basis_v1.csv</strong></span>
        <span>ROWS: <strong>200 (58 RAW · 142 MADE · 10 FOLD-IN)</strong></span>
        <span>PROPERTIES: <strong>13 CONTINUOUS SI NUMBERS AT 293 K, 1 ATM</strong></span>
      </div>
    </div>
  </header>

  <div class="shell">
    <aside class="sidebar" aria-label="Materials navigation">
      <h4>Explorer</h4>
      <ul>
        <li><a href="#mat-explorer">Interactive 200-Material Table</a></li>
        <li><a href="learn.html#learn-materials">Concept: 200-Material Basis &amp; Rx</a></li>
        <li><a href="reference.html#ref-material-table">Reference: MaterialTable</a></li>
      </ul>
    </aside>

    <main class="content" style="max-width: 1160px;">
      <h1 id="mat-explorer">200-Material Basis Explorer</h1>
      <p class="lead">
        Generated directly from <code>docs/plan/materials_basis_v1.csv</code> so no number is ever retyped. Developer names are shown for the observer only and never enter villager minds (<a href="reference.html#ref-inv-05"><code>INV-05</code></a>). Read how the 13 properties govern batteries, refining, and semiconductors in <a href="learn.html#learn-materials">Learn: 200-Material Basis &amp; Rx</a>.
      </p>

      <div class="filter-bar">
        <input id="mat-search" type="search" placeholder="Filter by ID, name, or group..." aria-label="Search materials">
        <select id="mat-group" aria-label="Filter by material group">
          <option value="all">All 10 Groups</option>
{group_options}
        </select>
        <select id="mat-origin" aria-label="Filter by raw or made">
          <option value="all">Raw + Made (200)</option>
          <option value="raw">Raw at World Creation (58)</option>
          <option value="made">Made via Operators (142)</option>
        </select>
        <span id="mat-count" style="font-family:var(--font-mono);font-size:0.8rem;color:var(--text-secondary);align-self:center;"></span>
      </div>

      <div style="overflow-x:auto;">
        <table>
          <thead>
            <tr>
              <th>ID</th><th>Dev Name</th><th>Origin</th><th>ρ</th><th>H</th><th>B</th><th>σ</th><th>Tm (K)</th><th>Ef</th><th>k</th><th>logσe</th><th>Eg</th><th>Opt</th><th>μ</th><th>Rx</th><th>Bio</th>
            </tr>
          </thead>
          <tbody id="mat-tbody">
{tbody_html}
          </tbody>
        </table>
      </div>
    </main>
  </div>

  <footer>
    Twelve Humans Documentation · Generated from <code>materials_basis_v1.csv</code> · <a href="index.html">Quick Starts</a> · <a href="learn.html">Learn</a> · <a href="reference.html">Reference</a>
  </footer>
  <script src="assets/app.js"></script>
</body>
</html>
"""
    OUT_PATH.write_text(doc, encoding="utf-8")
    print(f"Generated {OUT_PATH} ({len(rows)} materials).")


if __name__ == "__main__":
    main()
