#!/usr/bin/env node
// Browser gate for viewer-3d's clip editing. ONE entry point: it renders fixtures through the
// WORKTREE build, serves them, drives Playwright, cleans up, and exits nonzero on any failed
// assertion — so "the gate passed" is distinguishable from clicking around by hand.
//
// This is a pre-PR gate run on demand, NOT CI: it declares a Playwright dependency the workflows do
// not install, and the template loads Three.js from a CDN (so the run needs network).
//
// It no longer parse-checks the template. That step sliced the module script out of
// `viewer_3d.rs`'s source text, so it saw neither the classic bootstrap script nor anything the
// renderer substitutes in, and it ran only when somebody remembered to. `cargo test` owns it now:
// `cli/src/emitted_js_gate.rs` renders every HTML surface the crate emits and parses each inline
// script under the goal a browser would use, on every PR (#518).
//
// Usage:  node cli/tests/browser/run.mjs

import { execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtempSync, rmSync, writeFileSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const CLI = resolve(HERE, '../..');           // cli/
const ROOT = resolve(CLI, '..');              // repo root
const MANIFEST = join(CLI, 'Cargo.toml');

let failures = 0;
const ok = (name, cond, detail = '') => {
  if (cond) { console.log(`  PASS  ${name}`); return; }
  failures++; console.log(`  FAIL  ${name}${detail ? ` — ${detail}` : ''}`);
};
const near = (a, b, tol = 0.5) => Math.abs(a - b) <= tol;

// ---- fixtures: rendered by the WORKTREE build, never a globally installed release --------------
// `aware agent invoke …` off PATH resolves whatever CLI and agent happen to be installed, which
// would report green while never executing the change under test.
function renderFixture(scene) {
  const home = mkdtempSync(join(tmpdir(), 'aware-browser-'));
  try {
    const env = { ...process.env, AWARE_HOME: home };
    execFileSync('cargo', ['run', '--quiet', '--manifest-path', MANIFEST, '--',
      'agent', 'install', join(ROOT, '20-agents/_core/viewer-3d')], { env, stdio: 'pipe' });
    const inputs = join(home, 'inputs.json');
    writeFileSync(inputs, JSON.stringify({ scene }));
    const out = execFileSync('cargo', ['run', '--quiet', '--manifest-path', MANIFEST, '--',
      'agent', 'invoke', 'viewer-3d', 'render', '--inputs', `@${inputs}`, '--json'],
      { env, stdio: 'pipe', maxBuffer: 64 * 1024 * 1024 }).toString();
    const parsed = JSON.parse(out);
    if (!parsed.data || !parsed.data.html) throw new Error('render produced no html');
    return parsed.data.html;
  } finally { rmSync(home, { recursive: true, force: true }); }
}

// A frame with a grid, authored so the SAME model can be emitted z-up or y-up. Reference systems are
// plan-space either way (that is the contract), which is exactly what the y-up case checks.
const frameScene = (up) => {
  const P = (x, y, z) => (up === 'z' ? [x, z, y] : [x, y, z]);   // author in world terms, emit in scene terms
  return {
    meta: { name: `frame-${up}`, units: 'mm', up },
    groups: [{ key: 'g', label: 'G', color: '#60a5fa' }],
    elements: [
      { id: 'C1', kind: 'member', group: 'g', from: P(0, 0, 0), to: P(0, 4000, 0), section: { w: 200, d: 200 }, meta: { profile: 'HSS' } },
      { id: 'C2', kind: 'member', group: 'g', from: P(6000, 0, 0), to: P(6000, 4000, 0), section: { w: 200, d: 200 }, meta: { profile: 'HSS' } },
      { id: 'B1', kind: 'member', group: 'g', from: P(0, 4000, 0), to: P(6000, 4000, 0), section: { w: 150, d: 400 }, meta: { profile: 'W' } },
      { id: 'B2', kind: 'member', group: 'g', from: P(3000, 4000, -2000), to: P(3000, 4000, 2000), section: { w: 150, d: 300 }, meta: { profile: 'W' } },
    ],
    referenceSystems: [{
      id: 'GRID-1', kind: 'structural-grid', name: 'G', origin: [0, 0, 0],
      bounds: { minX: -500, maxX: 6500, minY: -2500, maxY: 2500 },
      axes: [{ id: 'GA-A', direction: 'x', offsetMm: 0, label: 'A' },
             { id: 'GA-B', direction: 'x', offsetMm: 6000, label: 'B' },
             { id: 'GA-1', direction: 'y', offsetMm: 0, label: '1' }],
      // FOOTING sits well below the steel on purpose: it is what makes the draw-floor assertion
      // real. With only ROOF, sceneBox.min and the mesh floor coincide and substituting one for the
      // other would still pass.
      levels: [{ id: 'GL-0', elevationMm: -3000, label: 'FOOTING' },
               { id: 'GL-1', elevationMm: 4000, label: 'ROOF' }],
    }],
  };
};

// The frame with three grid levels, two of them starting switched off (`visible:false`), as a producer
// sends "only the bottom-of-steel grid" (#771). With `objects`, it also carries an objects descriptor,
// so both panels (descriptor and legacy group list) are driven.
const gridLevelsScene = (objects) => {
  const scene = frameScene('z');
  scene.referenceSystems[0].levels = [
    { id: 'GL-0', elevationMm: -3000, label: 'FOOTING', visible: false },
    { id: 'GL-1', elevationMm: 0, label: 'EL +99.350 BOB' },
    { id: 'GL-2', elevationMm: 4000, label: 'ROOF', visible: false },
  ];
  if (objects) scene.legend = { v: 1, interaction: 'select', modes: [{ key: 'm', label: 'All', sections: [{
    key: 's', label: 'Members', categories: [{ key: 'c', label: null, rows: ['C1', 'C2', 'B1', 'B2'].map((id) => ({ key: id, label: id, targets: [id] })) }],
  }] }] };
  return scene;
};

// #797: arbitrary closed sections with holes, in both windings, with a repeated closing point, off-axis
// (eccentric) and rolled, so the browser can be asked which vertices were really extruded.
const OUTLINES = {
  TRAP: { from: [0, 0, 0], to: [3000, 0, 0], section: { w: 300, d: 200 },
    outer: [[-150, -100], [150, -100], [75, 100], [-75, 100]], holes: [] },
  BOXHOLE: { from: [0, 1000, 0], to: [0, 1000, 3000], section: { w: 200, d: 200 },
    outer: [[-100, 100], [-100, -100], [100, -100], [100, 100]], holes: [[[-50, -50], [50, -50], [50, 50], [-50, 50]]] },
  ECC: { from: [0, 2000, 0], to: [3000, 2000, 0], rot: 90, section: { w: 100, d: 60 },
    outer: [[0, 0], [100, 0], [100, 20], [20, 20], [20, 60], [0, 60], [0, 0]], holes: [] },
  // A 0.002 mm square 90 m off the axis: finer than single precision resolves at that distance (about
  // 0.008 mm), so it survives only if the viewer draws the section about its own centre.
  FAR: { from: [0, 5000, 0], to: [3000, 5000, 0], section: { w: 1, d: 1 },
    outer: [[90000, 90000], [90000.002, 90000], [90000.002, 90000.002], [90000, 90000.002]], holes: [] },
  CW: { from: [0, 4000, 0], to: [3000, 4000, 0], rot: 30, section: { w: 120, d: 80 },
    outer: [[10, 5], [10, 75], [110, 75], [110, 5], [10, 5]], holes: [[[30, 20], [30, 60], [90, 60], [90, 20]]] },
};
const outlineScene = () => ({
  meta: { name: 'outline', units: 'mm', up: 'z' },
  groups: [{ key: 'g', label: 'G', color: '#60a5fa' }],
  elements: Object.entries(OUTLINES).map(([id, o]) => ({
    id, kind: 'member', group: 'g', from: o.from, to: o.to, ...(o.rot === undefined ? {} : { rot: o.rot }),
    section: o.section, xsection: { shape: 'outline', outer: o.outer, holes: o.holes },
  })),
});

const rollScene = (up) => {
  const P = (x, y, z) => (up === 'z' ? [x, y, z] : [x, z, y]);
  const members = [
    ['I', { shape: 'i', d: 300, bf: 180, tw: 10, tf: 16 }],
    ['C', { shape: 'channel', d: 260, bf: 90, tw: 9, tf: 14 }],
    ['L', { shape: 'angle', d: 200, b: 120, t: 12 }],
    ['RHS', { shape: 'rhs', d: 220, b: 140, t: 10 }],
    ['CHS', { shape: 'chs', od: 180, t: 10 }],
    ['RECT', { shape: 'rect', w: 120, d: 240 }],
  ].map(([id, xsection], index) => ({
    id, kind: 'member', group: 'g', from: P(index * 500, 0, 0), to: P(index * 500, 0, 1200),
    rot: 82.7, xsection,
  }));
  members.push(
    { id: 'DOWN', kind: 'member', group: 'g', from: P(3200, 0, 1200), to: P(3200, 0, 0), rot: 65.2, xsection: { shape: 'angle', d: 200, b: 120, t: 12 } },
    { id: 'HORIZONTAL', kind: 'member', group: 'g', from: P(3600, 0, 300), to: P(4600, 0, 300), rot: -23.5, xsection: { shape: 'channel', d: 260, bf: 90, tw: 9, tf: 14 } },
    { id: 'SLOPED', kind: 'member', group: 'g', from: P(3600, 500, 0), to: P(4600, 1100, 800), rot: 81, xsection: { shape: 'rhs', d: 220, b: 140, t: 10 } },
  );
  const boundaries = [-540, -360, -180, -0, 0, 180, 360, 540];
  boundaries.forEach((rot, index) => members.push({
    id: `BOUND-${index}`, kind: 'member', group: 'g', from: P(index * 260, 1700, 0), to: P(index * 260, 1700, 500),
    rot, xsection: { shape: 'rect', w: 80, d: 140 },
  }));
  [0.000999, 0.001, 0.001001].forEach((horizontal, index) => {
    const z = Math.sqrt(1 - horizontal * horizontal);
    members.push({ id: `NEAR-${index}`, kind: 'member', group: 'g', from: P(2600 + index * 300, 1700, 0),
      to: P(2600 + index * 300 + horizontal * 1000, 1700, z * 1000), rot: 82.7,
      xsection: { shape: 'angle', d: 180, b: 100, t: 10 } });
  });
  return { meta: { name: `roll-${up}`, units: 'mm', up }, groups: [{ key: 'g', label: 'Profiles', color: '#60a5fa' }], elements: members };
};

function serve(pages) {
  const server = createServer((req, res) => {
    const body = pages[req.url];
    if (!body) { res.writeHead(404); res.end('no'); return; }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(body);
  });
  return new Promise((r) => server.listen(0, '127.0.0.1', () => r(server)));
}

// ---- Playwright, acquired explicitly ----------------------------------------------------------
// The repo declares no Playwright dependency, so without this the gate dies before asserting
// anything — on the one machine where that matters. Fail with the install command, not a stack.
const PW_VERSION = '1.49.1';
async function loadPlaywright() {
  // Deliberately NOT an `npx` probe. npx RUNS a package; it does not install it where a later
  // `import('playwright')` resolves — so probing it reports "available" and the import fails anyway,
  // which is worse than failing honestly. Either it imports from this directory's own node_modules,
  // or we name the exact prerequisite and stop.
  try { return (await import('playwright')).chromium; }
  catch (e) {
    console.error(['', 'SETUP: Playwright is not installed for this gate.',
      `  cd ${HERE}`, '  npm install', `  npx playwright@${PW_VERSION} install chromium`,
      `  (${e.code || e.message})`, ''].join('\n'));
    process.exit(2);
  }
}

(async () => {
  console.log('viewer-3d clip browser gate\n');
  console.log('fixtures (rendered by the worktree build in a temp AWARE_HOME):');
  const pages = {
    '/zup.html': renderFixture(frameScene('z')), '/yup.html': renderFixture(frameScene('y')),
    '/roll-z.html': renderFixture(rollScene('z')), '/roll-y.html': renderFixture(rollScene('y')),
    '/grid-objects.html': renderFixture(gridLevelsScene(true)), '/grid-legacy.html': renderFixture(gridLevelsScene(false)),
    '/outline.html': renderFixture(outlineScene()),
  };
  ok('z-up fixture rendered', pages['/zup.html'].length > 10000);
  ok('y-up fixture rendered', pages['/yup.html'].length > 10000);
  ok('z-up member-roll fixture rendered', pages['/roll-z.html'].length > 10000);
  ok('y-up member-roll fixture rendered', pages['/roll-y.html'].length > 10000);

  const chromium = await loadPlaywright();
  const server = await serve(pages);
  const base = `http://127.0.0.1:${server.address().port}`;
  // AWARE_GATE_CHROME: an installed Chrome/Chromium to drive instead of Playwright's pinned download
  // (a machine that has Chrome but not the pinned browser build can still run the gate).
  const browser = await chromium.launch(process.env.AWARE_GATE_CHROME ? { executablePath: process.env.AWARE_GATE_CHROME } : {});

  const open = async (path) => {
    const page = await browser.newPage({ viewport: { width: 1280, height: 860 } });
    const errors = [];
    page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
    page.on('pageerror', (e) => errors.push(String(e)));
    await page.goto(`${base}${path}`);
    await page.waitForFunction('window.__viewer3d && window.__viewer3d.count() > 0', null, { timeout: 20000 });
    return { page, errors };
  };

  try {
    // ---- canonical member roll: actual rendered bases and vertices -----------------------------
    for (const up of ['z', 'y']) {
      console.log(`\n${up}-up member roll:`);
      const { page, errors } = await open(`/roll-${up}.html`);
      const ids = ['I', 'C', 'L', 'RHS', 'CHS', 'RECT', 'DOWN', 'HORIZONTAL', 'SLOPED'];
      for (const id of ids) {
        const frame = await page.evaluate((memberId) => window.__viewer3d.memberFrame(memberId), id);
        const vertices = await page.evaluate((memberId) => window.__viewer3d.memberVertices(memberId), id);
        const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        ok(`${up}-up ${id}: rendered roll frame is present`, !!frame);
        ok(`${up}-up ${id}: rendered basis is orthonormal`, frame &&
          Math.abs(dot(frame.world.x, frame.world.y)) < 1e-9 &&
          dot(cross(frame.world.x, frame.world.y), frame.world.axis) > 1 - 1e-9);
        ok(`${up}-up ${id}: actual profile vertices are finite`, vertices.length >= 8 && vertices.flat().every(Number.isFinite), `vertices=${vertices.length}`);
      }
      // Golden proof for the regression behind #425: metadata alone is not enough.  For the
      // vertical asymmetric angle, assert both the rolled basis and one real mesh corner.  These
      // fail if orientMember/memberFrame reports 82.7 degrees but renders the zero-roll frame.
      const angle = await page.evaluate(() => ({
        frame: window.__viewer3d.memberFrame('L'),
        vertices: window.__viewer3d.memberVertices('L'),
      }));
      const radians = 82.7 * Math.PI / 180, c = Math.cos(radians), s = Math.sin(radians);
      const expectedX = up === 'z' ? [c, 0, s] : [c, 0, -s];
      const expectedY = up === 'z' ? [-s, 0, c] : [-s, 0, -c];
      const expectedAxis = up === 'z' ? [0, -1, 0] : [0, 1, 0];
      const vecNear = (a, b, tol = 1e-6) => a && b && a.length === b.length && a.every((v, i) => near(v, b[i], tol));
      ok(`${up}-up L: rendered 82.7-degree X axis is golden`, vecNear(angle.frame.world.x, expectedX, 1e-9), JSON.stringify(angle.frame.world.x));
      ok(`${up}-up L: rendered 82.7-degree Y axis is golden`, vecNear(angle.frame.world.y, expectedY, 1e-9), JSON.stringify(angle.frame.world.y));
      const center = [1000, 600, 0];
      const expectedCorner = center.map((v, i) => v - 60 * expectedX[i] - 100 * expectedY[i] - 600 * expectedAxis[i]);
      const zeroCorner = up === 'z' ? [940, 1200, -100] : [940, 0, 100];
      ok(`${up}-up L: actual asymmetric-profile vertex carries authored roll`,
        angle.vertices.some((v) => vecNear(v, expectedCorner)), `expected=${JSON.stringify(expectedCorner)}`);
      ok(`${up}-up L: actual asymmetric-profile vertex is not left at zero roll`,
        !angle.vertices.some((v) => vecNear(v, zeroCorner)), `zero=${JSON.stringify(zeroCorner)}`);
      const expectedBoundary = [-180, 0, -180, 0, 0, -180, 0, -180];
      for (let index = 0; index < expectedBoundary.length; index++) {
        const frame = await page.evaluate((memberId) => window.__viewer3d.memberFrame(memberId), `BOUND-${index}`);
        ok(`${up}-up boundary ${index}: normalized half-open angle`, frame && near(frame.scene.rot, expectedBoundary[index], 1e-9), `rot=${frame && frame.scene.rot}`);
      }
      for (let index = 0; index < 3; index++) {
        const frame = await page.evaluate((memberId) => window.__viewer3d.memberFrame(memberId), `NEAR-${index}`);
        ok(`${up}-up near-vertical ${index}: frame remains finite`, frame && Object.values(frame.scene).flat(Infinity).filter((v) => typeof v === 'number').every(Number.isFinite));
      }
      const screenshot = join(tmpdir(), `aware-viewer-member-roll-${up}.png`);
      await page.screenshot({ path: screenshot, fullPage: true });
      ok(`${up}-up member-roll screenshot captured`, readFileSync(screenshot).length > 1000, screenshot);
      ok(`${up}-up member-roll console clean`, errors.length === 0, errors.join(' | '));
      await page.close();
    }

    // ---- the coordinate invariant, in both directions ------------------------------------------
    for (const up of ['z', 'y']) {
      console.log(`\n${up}-up scene:`);
      const { page, errors } = await open(`/${up}up.html`);
      const grids = await page.evaluate('window.__viewer3d.referenceSystemSegments()');
      const level = grids[0].levels.find((l) => l.label === 'ROOF');
      const ys = level.segments.flat().map((p) => p[1]);
      ok(`${up}-up: a grid level is horizontal`, ys.every((y) => near(y, ys[0])), `world Y = ${ys.join(', ')}`);
      ok(`${up}-up: the level sits at its elevation`, near(level.y, 4000) && near(ys[0], 4000), `y=${level.y}`);
      const footing = grids[0].levels.find((l) => l.label === 'FOOTING');
      ok(`${up}-up: a datum BELOW the steel is horizontal too`,
        near(footing.y, -3000) && footing.segments.flat().every((p) => near(p[1], -3000)), `y=${footing.y}`);
      // A level that is horizontal must span the two PLAN axes and not the vertical one.
      const spans = level.segments.map((s) => [s[1][0] - s[0][0], s[1][1] - s[0][1], s[1][2] - s[0][2]]);
      ok(`${up}-up: level spans plan axes only`, spans.every((d) => near(d[1], 0)), JSON.stringify(spans));
      // Interrogating the transform alone would stay green if rendering dropped or re-transformed
      // the grid, so assert what was actually DRAWN.
      // Every level draws the whole axis set at its own elevation (#771): 3 axes x 2 levels, no crosshairs.
      const drawn = await page.evaluate('window.__viewer3d.gridRenderables()');
      const drawnCrosshairs = drawn.filter((l) => l.role === 'level');
      const drawnAxes = drawn.filter((l) => l.role === 'axis');
      ok(`${up}-up: grid lines are rendered at every level`, drawnAxes.length === 6 && drawnCrosshairs.length === 0,
        `${drawnAxes.length} axis lines / ${drawnCrosshairs.length} crosshair segments`);
      const roof = drawnAxes.filter((l) => l.level === 'GL-1');
      ok(`${up}-up: the RENDERED roof grid is horizontal at 4000`,
        roof.length === 3 && roof.every((l) => near(l.a[1], 4000) && near(l.b[1], 4000)),
        JSON.stringify(drawnAxes.map((l) => [l.level, l.a[1], l.b[1]])));
      const footingLines = drawnAxes.filter((l) => l.level === 'GL-0');
      ok(`${up}-up: the RENDERED footing grid is horizontal at -3000`,
        footingLines.length === 3 && footingLines.every((l) => near(l.a[1], -3000) && near(l.b[1], -3000)), `${footingLines.length} footing lines`);
      ok(`${up}-up: console clean`, errors.length === 0, errors.join(' | '));
      await page.close();
    }

    // ---- grid lines: one switch per level, a whole-grid switch, visible:false starts off (#771) ---
    for (const kind of ['objects', 'legacy']) {
      console.log(`\ngrid switches (${kind} panel):`);
      const { page, errors } = await open(`/grid-${kind}.html`);
      const V = (js) => page.evaluate(js);
      const shown = async () => Object.fromEntries((await V('window.__viewer3d.gridLevels()')).map((l) => [l.id, l.shown]));
      const rows = () => page.$$eval('#legend [data-grid]', (ns) => ns.map((n) => ({
        key: n.dataset.grid, text: n.textContent, checked: n.getAttribute('aria-checked'), role: n.getAttribute('role'), tag: n.tagName })));
      const clickRow = (key) => page.click(`#legend [data-grid="${key}"]`);

      let s = await shown();
      ok(`${kind}: visible:false levels start off, the bottom-of-steel level on`, s['GL-0'] === false && s['GL-1'] === true && s['GL-2'] === false, JSON.stringify(s));
      const drawn = await V('window.__viewer3d.gridRenderables()');
      ok(`${kind}: only the switched-on level's lines are shown`,
        drawn.filter((l) => l.shown).length === 3 && drawn.filter((l) => l.shown).every((l) => l.level === 'GL-1'),
        JSON.stringify(drawn.map((l) => [l.level, l.shown])));
      let r = await rows();
      ok(`${kind}: rows are All levels, then levels highest first`,
        JSON.stringify(r.map((x) => x.key)) === JSON.stringify(['grid:GRID-1', 'level:GL-2', 'level:GL-1', 'level:GL-0']), JSON.stringify(r.map((x) => x.key)));
      ok(`${kind}: each row is ONE checkbox button (one tab stop)`, r.every((x) => x.tag === 'BUTTON' && x.role === 'checkbox'));
      ok(`${kind}: the level row carries its full label`, r[2].text.includes('EL +99.350 BOB'), r[2].text);
      ok(`${kind}: the All levels name contains its visible label`,
        (await page.getAttribute('#legend [data-grid="grid:GRID-1"]', 'aria-label')) === 'All levels');
      ok(`${kind}: All levels is mixed, BOB on, the others off`,
        r[0].checked === 'mixed' && r[2].checked === 'true' && r[1].checked === 'false' && r[3].checked === 'false', JSON.stringify(r.map((x) => x.checked)));
      ok(`${kind}: snapping uses only the shown level`, (await V('window.__viewer3d.clipSnapCount("grid-line")')) === 3);

      await clickRow('level:GL-2');
      s = await shown(); r = await rows();
      ok(`${kind}: clicking a level row shows that level`, s['GL-2'] === true && r[1].checked === 'true' && r[0].checked === 'mixed', JSON.stringify(s));
      ok(`${kind}: snapping follows the switch`, (await V('window.__viewer3d.clipSnapCount("grid-line")')) === 6);
      await clickRow('grid:GRID-1');   // mixed -> show all
      s = await shown(); r = await rows();
      ok(`${kind}: All levels from mixed shows every level`, Object.values(s).every(Boolean) && r[0].checked === 'true', JSON.stringify(s));
      await clickRow('grid:GRID-1');   // all on -> hide all
      s = await shown(); r = await rows();
      ok(`${kind}: All levels from on hides every level`, Object.values(s).every((v) => !v) && r.every((x) => x.checked === 'false'), JSON.stringify(s));
      ok(`${kind}: nothing to snap to with the grid off`, (await V('window.__viewer3d.clipSnapCount("grid-line")')) === 0);
      // Keyboard: the row is a real button, so Space toggles it.
      await page.focus('#legend [data-grid="level:GL-1"]'); await page.keyboard.press('Space');
      ok(`${kind}: Space on a focused level row toggles it`, (await shown())['GL-1'] === true);
      ok(`${kind}: a grid row selects nothing`, (await V('window.__viewer3d.selectionCount()')) === 0);

      if (kind === 'objects') {
        // Isolating an object leaves the grid as it is; Show all leaves it too.
        await page.hover('#legend .orow[data-key="C1"]'); await page.click('#legend .orow[data-key="C1"] [data-act=iso]');
        ok('objects: isolating an object does not hide the grid', (await shown())['GL-1'] === true);
        await page.click('#legClear');   // "Exit isolation"
        ok('objects: exiting isolation leaves the grid switches alone', (await shown())['GL-1'] === true);
        // Show all proper (no isolation): hide an object, move a level AWAY from its authored default, then Show all.
        await clickRow('level:GL-2');   // ROOF on (authored off)
        await page.click('#legend .orow[data-key="C2"] [data-act=vis]');
        ok('objects: Show all is offered', (await page.textContent('#legClear')) === 'Show all');
        await page.click('#legClear');
        ok('objects: Show all leaves the grid switches as the person set them', JSON.stringify(await shown()) === JSON.stringify({ 'GL-0': false, 'GL-1': true, 'GL-2': true }), JSON.stringify(await shown()));
        ok('objects: Show all still shows the hidden object', (await V('window.__viewer3d.visibleCount()')) === 4);
        await clickRow('level:GL-2');   // back to the default for the search checks
        // Search: a level label lists only that row; "grid" lists the block; neither counts as an object.
        await page.fill('#legend .osearch input', 'bob');
        r = await rows();
        ok('objects: a level label search lists just that grid row', r.length === 1 && r[0].key === 'level:GL-1', JSON.stringify(r.map((x) => x.key)));
        ok('objects: a grid-only match is not "No objects match"', !(await page.$('#legend .oempty')));
        await page.fill('#legend .osearch input', 'grid');
        ok('objects: "grid" lists the whole block', (await rows()).length === 4);
        await page.fill('#legend .osearch input', 'zzz');
        ok('objects: no match anywhere says so', (await rows()).length === 0 && !!(await page.$('#legend .oempty')));
        await page.fill('#legend .osearch input', '');
      } else {
        ok('legacy: the group row is still listed beside the grid block', !!(await page.$('#legend .row[data-key="g"]')));
      }
      const shot = join(tmpdir(), `aware-viewer-grid-${kind}.png`);
      await page.screenshot({ path: shot });
      ok(`${kind}: grid screenshot captured`, readFileSync(shot).length > 1000, shot);
      ok(`${kind}: console clean`, errors.length === 0, errors.join(' | '));
      await page.close();
    }

    // ---- clip editing --------------------------------------------------------------------------
    console.log('\nclip editing (z-up):');
    const { page, errors } = await open('/zup.html');
    const V = (js) => page.evaluate(js);

    await V('window.__viewer3d.addClipBox(0)');
    let clips = await V('window.__viewer3d.getClips()');
    ok('a box clip keeps its source Box3', clips.length === 1 && clips[0].box !== null);
    ok('a new clip is auto-selected', clips[0].selected === true);
    const before = clips[0].box.max[1];

    // Disabling stops it CUTTING, not just counting: assert a point outside the box is actually
    // reported clipped while it is on, and not while it is off. Counting planes alone would pass
    // with reversed normals or with renderer clipping disabled entirely.
    const inside = [3000, 2000, 0];
    const outside = [3000, 20000, 0];
    ok('a point outside the box is clipped', (await V(`window.__viewer3d.pointClipped([${outside}])`)) === true);
    ok('a point inside the box is not', (await V(`window.__viewer3d.pointClipped([${inside}])`)) === false);
    await V(`window.__viewer3d.toggleClip('${clips[0].id}', false)`);
    ok('disabled clip contributes no planes', (await V('window.__viewer3d.clipPlanes()')) === 0);
    ok('disabled clip stops clipping', (await V(`window.__viewer3d.pointClipped([${outside}])`)) === false);
    ok('disabled clip still exists', (await V('window.__viewer3d.getClips()')).length === 1);
    await V(`window.__viewer3d.toggleClip('${clips[0].id}', true)`);
    ok('re-enabled clip cuts again', (await V('window.__viewer3d.clipPlanes()')) === 6);
    ok('re-enabled clip clips again', (await V(`window.__viewer3d.pointClipped([${outside}])`)) === true);

    // Rename rejects blank and case-insensitive duplicates.
    ok('rename accepts a new name', (await V(`window.__viewer3d.renameClip('${clips[0].id}','Roof cut')`)) === true);
    ok('rename rejects blank', (await V(`window.__viewer3d.renameClip('${clips[0].id}','   ')`)) === false);
    await V('window.__viewer3d.addClipBox(0)');
    const two = await V('window.__viewer3d.getClips()');
    ok('rename rejects a case-insensitive duplicate',
      (await V(`window.__viewer3d.renameClip('${two[1].id}','ROOF CUT')`)) === false);

    // The panel renders a row per clip, and every control is a real button.
    ok('the clip panel is visible', await page.isVisible('#clips.show'));
    ok('one row per clip', (await page.locator('#clips .crow').count()) === 2);
    ok('row controls are buttons',
      (await page.locator('#clips .crow button.cvis').count()) === 2 &&
      (await page.locator('#clips .crow button.cren').count()) === 2 &&
      (await page.locator('#clips .crow button.cdel').count()) === 2);
    ok('the enable control exposes checked state',
      (await page.locator('#clips .crow .cvis').first().getAttribute('aria-checked')) !== null);

    // Dragging a face handle moves that face and only that face.
    await V(`window.__viewer3d.setSelectedClips(['${two[0].id}'])`);
    const handles = await V('window.__viewer3d.clipHandlesScreen()');
    const topArrow = handles.find((h) => h.axis === 'y' && h.sign === 1 && h.arrow && !h.behind);
    ok('a +Y face handle is projected on screen', !!topArrow);
    if (topArrow) {
      await page.mouse.move(topArrow.x, topArrow.y);
      await page.mouse.down();
      await page.mouse.move(topArrow.x, topArrow.y - 120, { steps: 12 });
      await page.mouse.up();
      const after = (await V('window.__viewer3d.getClips()'))[0].box;
      ok('the dragged face moved', !near(after.max[1], before, 5), `max.y ${before} → ${after.max[1]}`);
      ok('the opposite face did not', near(after.min[1], clips[0].box.min[1], 1));
    }

    // ---- Escape mid-drag reverts, and leaves nothing stuck ------------------------------------
    // Previously only string-asserted, so a broken rollback or a stranded controls.enabled=false
    // would have passed.
    // Start from a FRESH clip: the drag above pushed the +Y handle up to y≈42, which is underneath
    // the toolbar overlay — the canvas never sees a pointerdown there. `usable` below keeps that
    // trap from recurring silently.
    await V('window.__viewer3d.clearClips()');
    await V('window.__viewer3d.addClipBox(0)');
    const fresh = (await V('window.__viewer3d.getClips()'))[0];
    await V(`window.__viewer3d.setSelectedClips(['${fresh.id}'])`);
    const usable = (h) => !h.behind && h.y > 110 && h.y < 800 && h.x > 40 && h.x < 1240;   // clear of the toolbar and the panels
    const h2 = (await V('window.__viewer3d.clipHandlesScreen()')).find((h) => h.arrow && usable(h));
    if (h2) {
      const boxBefore = (await V('window.__viewer3d.getClips()'))[0].box;
      await page.mouse.move(h2.x, h2.y);
      await page.mouse.down();
      await page.mouse.move(h2.x, h2.y - 60, { steps: 8 });
      ok('a live drag disables orbit', (await V('window.__viewer3d.controlsEnabled()')) === false);
      ok('the drag is reported live', (await V('window.__viewer3d.gestureState()')).dragging === true);
      await page.keyboard.press('Escape');
      const boxAfter = (await V('window.__viewer3d.getClips()'))[0].box;
      ok('Escape reverts the dragged geometry',
        near(boxAfter.min[0], boxBefore.min[0], 0.001) && near(boxAfter.max[0], boxBefore.max[0], 0.001) &&
        near(boxAfter.min[1], boxBefore.min[1], 0.001) && near(boxAfter.max[1], boxBefore.max[1], 0.001) &&
        near(boxAfter.min[2], boxBefore.min[2], 0.001) && near(boxAfter.max[2], boxBefore.max[2], 0.001),
        JSON.stringify({ boxBefore, boxAfter }));
      ok('Escape clears the gesture', (await V('window.__viewer3d.gestureState()')).gesture === null);
      ok('Escape restores orbit', (await V('window.__viewer3d.controlsEnabled()')) === true);
      await page.mouse.up();
      ok('the stray release changes nothing', (await V('window.__viewer3d.gestureState()')).gesture === null);
    } else { ok('a draggable handle was clear of the chrome for the revert case', false); }

    // Delete removes only the selected clip.
    await V('window.__viewer3d.deleteSelectedClips()');
    ok('delete removes the selected clip', (await V('window.__viewer3d.getClips()')).length === 0);
    await V('window.__viewer3d.clearClips()');

    // ---- turning a clip box: real drags on the arcs, the Clips-list angle fields, Reset ----------
    console.log('\nclip-box rotation (z-up):');
    {
      await V('window.__viewer3d.addClipBox(0)');
      const box0 = (await V('window.__viewer3d.getClips()'))[0];
      const id = box0.id;
      await V(`window.__viewer3d.setSelectedClips(['${id}'])`);
      const usable = (h) => !h.behind && h.y > 110 && h.y < 800 && h.x > 40 && h.x < 1000;
      const arcs = await V('window.__viewer3d.clipArcsScreen()');
      ok('one selected box shows three arcs', new Set(arcs.map((a) => a.axis)).size === 3, JSON.stringify([...new Set(arcs.map((a) => a.axis))]));
      // Inset corners of the SQUARE box in plan (render X/Z; render Y is the producer's vertical Z).
      const cornersOf = (b) => { const midY = (b.min[1] + b.max[1]) / 2, e = 20;
        return [[b.min[0] + e, midY, b.min[2] + e], [b.min[0] + e, midY, b.max[2] - e],
                [b.max[0] - e, midY, b.min[2] + e], [b.max[0] - e, midY, b.max[2] - e]]; };
      // The CURRENT box's extents: a face drag below changes them.
      const clippedCorners = async () => { const b = (await V('window.__viewer3d.getClips()'))[0].box, out = [];
        for (const p of cornersOf(b)) out.push(await V(`window.__viewer3d.pointClipped([${p}])`)); return out; };
      ok('a square box keeps all four plan corners', (await clippedCorners()).every((c) => c === false));

      // Drag the Z arc (about the vertical) from its middle to its far end: a real pointer drag.
      const zArc = arcs.filter((a) => a.axis === 'z' && usable(a));
      ok('the Z arc is on screen, clear of the chrome', zArc.length > 6, `${zArc.length} usable samples`);
      const dragArc = async (axis, shift) => {
        const pts = (await V('window.__viewer3d.clipArcsScreen()')).filter((a) => a.axis === axis && usable(a));
        if (pts.length < 6) return null;
        const a = pts[Math.floor(pts.length / 3)], b = pts[pts.length - 1];
        await page.mouse.move(a.x, a.y);
        if (shift) await page.keyboard.down('Shift');
        await page.mouse.down();
        await page.mouse.move(b.x, b.y, { steps: 14 });
        const readout = (await page.textContent('#readout')) || '';
        await page.mouse.up();
        if (shift) await page.keyboard.up('Shift');
        return readout;
      };
      const r1 = await dragArc('z', false);
      let c1 = (await V('window.__viewer3d.getClips()'))[0];
      ok('dragging the Z arc turns the box about Z only', c1.rotationDeg[2] !== 0 && c1.rotationDeg[0] === 0 && c1.rotationDeg[1] === 0, JSON.stringify(c1.rotationDeg));
      ok('the drag snaps to 5°', Number.isInteger(c1.rotationDeg[2] / 5), String(c1.rotationDeg[2]));
      ok('the readout names the angle and axis', /^-?\d+° · Z$/.test(r1 || ''), r1);
      ok('the turned box still cuts with six planes', (await V('window.__viewer3d.clipPlanes()')) === 6);
      ok('the turned box cuts a plan corner the square box kept', (await clippedCorners()).some((c) => c === true));
      ok('the box keeps its size while turning', near(c1.box.max[0] - c1.box.min[0], box0.box.max[0] - box0.box.min[0], 0.001));

      // Shift turns freely: the readout shows a decimal angle.
      const r2 = await dragArc('z', true);
      ok('Shift turns freely (decimal readout)', /^-?\d+\.\d° · Z$/.test(r2 || ''), r2);

      // A face drag on the turned box moves that face along the box's own axis; the opposite face stays.
      const pre = await V(`window.__viewer3d.clipFaceAnchors('${id}')`);
      const arrow = (await V('window.__viewer3d.clipHandlesScreen()')).find((h) => h.arrow && h.axis === 'x' && usable(h));
      ok('a turned box shows an X face arrow on screen', !!arrow);
      if (arrow) {
        const opp = arrow.sign > 0 ? '-x' : '+x', moved = arrow.sign > 0 ? '+x' : '-x';
        await page.mouse.move(arrow.x, arrow.y); await page.mouse.down();
        await page.mouse.move(arrow.x + 70, arrow.y + 10, { steps: 10 }); await page.mouse.up();
        const post = await V(`window.__viewer3d.clipFaceAnchors('${id}')`);
        const d = (p, q) => Math.hypot(p[0] - q[0], p[1] - q[1], p[2] - q[2]);
        ok('the dragged face moved', d(pre[moved], post[moved]) > 5, `${d(pre[moved], post[moved]).toFixed(2)} mm`);
        ok('the opposite face stayed put (1e-6 mm)', d(pre[opp], post[opp]) < 1e-6, `${d(pre[opp], post[opp])}`);
      }

      // The Clips list: type an angle, a non-number keeps the draft and explains, Esc reverts, Reset squares it.
      ok('the rotation strip shows for one selected box', await page.isVisible('#clips .crot'));
      const field = (axis) => page.locator(`#clips .crotin[data-axis="${axis}"]`);
      await field('x').click(); await field('x').fill('12'); await page.keyboard.press('Enter');
      c1 = (await V('window.__viewer3d.getClips()'))[0];
      ok('a typed X angle is taken exactly', c1.rotationDeg[0] === 12, JSON.stringify(c1.rotationDeg));
      await field('y').click(); await field('y').fill('450'); await page.keyboard.press('Enter');
      ok('an angle past a full turn folds (450 → 90)', (await V('window.__viewer3d.getClips()'))[0].rotationDeg[1] === 90);
      await field('y').click(); await field('y').fill('abc'); await page.keyboard.press('Enter');
      ok('a non-number keeps the draft, marked invalid', (await field('y').inputValue()) === 'abc' && (await field('y').getAttribute('aria-invalid')) === 'true');
      ok('a non-number says what to type', ((await page.textContent('#clips .crot .cerr')) || '').includes('Type the angle in degrees, for example 15 or -30.'));
      ok('a non-number changes nothing', (await V('window.__viewer3d.getClips()'))[0].rotationDeg[1] === 90);
      await field('y').press('Escape');
      ok('Esc puts the angle back', (await field('y').inputValue()) === '90' && !(await page.isVisible('#clips .crot .cerr')));
      const shot = join(tmpdir(), 'aware-viewer-clip-rotation.png');
      await page.screenshot({ path: shot });
      ok('rotation screenshot captured', readFileSync(shot).length > 1000, shot);
      await page.click('#clips .crotreset');
      ok('Reset rotation squares the box', (await V('window.__viewer3d.getClips()'))[0].rotationDeg.every((a) => a === 0));
      ok('Reset rotation hides itself once square', (await page.locator('#clips .crotreset').count()) === 0);
      ok('the square box keeps all four plan corners again', (await clippedCorners()).every((c) => c === false));
      // A typed angle committed by leaving the field must not swallow where focus went next.
      await field('y').click(); await field('y').fill('5'); await field('z').click();
      ok('leaving an angle for another field commits it', (await V('window.__viewer3d.getClips()'))[0].rotationDeg[1] === 5);
      await page.waitForTimeout(50);
      ok('…and the caret lands in the field clicked', (await page.evaluate("document.activeElement && document.activeElement.dataset.axis")) === 'z');
      await field('z').fill('25'); await page.click('#clips .crotreset');
      ok('a click on Reset right after typing still resets', (await V('window.__viewer3d.getClips()'))[0].rotationDeg.every((a) => a === 0));
      // A row control pressed right after typing must act too (the commit's repaint must not eat it).
      await field('x').click(); await field('x').fill('8'); await page.click('#clips .crow .cvis');
      const afterVis = (await V('window.__viewer3d.getClips()'))[0];
      ok('a click on the row show/hide right after typing commits the angle and still toggles', afterVis.rotationDeg[0] === 8 && afterVis.enabled === false, JSON.stringify(afterVis));
      await page.click('#clips .crow .cvis');
      ok('…and toggles back', (await V('window.__viewer3d.getClips()'))[0].enabled === true);
      // An invalid draft left for another field stays flagged, and focus is not dragged back to it.
      await field('y').click(); await field('y').fill('abc'); await field('z').click(); await page.waitForTimeout(50);
      ok('leaving an invalid angle keeps the draft flagged', (await field('y').getAttribute('aria-invalid')) === 'true' && (await field('y').inputValue()) === 'abc');
      ok('…and the caret stays where it was clicked', (await page.evaluate("document.activeElement && document.activeElement.dataset.axis")) === 'z');
      await page.keyboard.press('Escape');
      await field('y').click(); await page.keyboard.press('Escape');
      ok('Esc clears the invalid draft', (await field('y').getAttribute('aria-invalid')) === null);
      await field('x').click(); await field('x').fill('0'); await page.keyboard.press('Enter');
      // Edge-on: from the top the box's X ring is seen side-on, so a drag on it measures no angle and
      // must leave a typed 17° alone (not snap it to 15°).
      await field('x').click(); await field('x').fill('17'); await page.keyboard.press('Enter');
      await page.evaluate('document.activeElement && document.activeElement.blur()');
      await page.click('#projBtn'); await page.click('#proj [data-proj="ortho"]');   // parallel rays: the ring is edge-on everywhere
      await page.keyboard.press('t'); await page.waitForTimeout(400);
      const xs = (await V('window.__viewer3d.clipArcsScreen()')).filter((a) => a.axis === 'x' && usable(a));
      ok('the X arc is on screen from the top', xs.length > 2, `${xs.length}`);
      if (xs.length > 2) {
        const s0 = xs[Math.floor(xs.length / 2)];
        await page.mouse.move(s0.x, s0.y); await page.mouse.down(); await page.mouse.move(s0.x + 25, s0.y + 25, { steps: 8 });
        const ro = (await page.textContent('#readout')) || '';
        await page.mouse.up();
        ok('an edge-on arc says so', ro.includes('edge-on'), ro);
        ok('an edge-on drag leaves a typed 17° alone', (await V('window.__viewer3d.getClips()'))[0].rotationDeg[0] === 17,
          JSON.stringify((await V('window.__viewer3d.getClips()'))[0].rotationDeg));
      }
      ok('console clean through clip rotation', errors.length === 0, errors.join(' | '));
      // Back to the page's opening view (perspective, iso) for the draw cases below.
      await page.reload();
      await page.waitForFunction('window.__viewer3d && window.__viewer3d.count() > 0', null, { timeout: 20000 });
    }

    console.log('\nclip-box arc angle entry (z-up):');
    {
      const id = await V('window.__viewer3d.addClipBox(0)');
      const clip = async () => (await V('window.__viewer3d.getClips()'))[0];
      const field = page.locator('#clip-angle-entry input');
      const alert = page.locator('#clip-angle-entry [role="alert"]');
      const closed = async () => !(await field.isVisible()) && await V('window.__viewer3d.clipAngleEntry() === null');
      const arcPoint = async (axis) => page.evaluate((axis) => {
        const arcs = window.__viewer3d.clipArcsScreen();
        const handles = window.__viewer3d.clipHandlesScreen();
        return arcs.find((a) => a.axis === axis && a.i >= 4 && a.i <= 20 && a.i % 2 === 0 &&
          !a.behind && a.y > 110 && a.y < 800 && a.x > 40 && a.x < 1000 &&
          document.elementFromPoint(a.x, a.y)?.matches('#app canvas') &&
          ![...handles, ...arcs.filter((other) => other.axis !== axis)].some((h) =>
            !h.behind && Math.hypot(h.x - a.x, h.y - a.y) < 3));
      }, axis);
      const open = async (axis) => {
        const p = await arcPoint(axis);
        if (!p) throw new Error(`No usable ${axis.toUpperCase()} arc sample`);
        await page.mouse.dblclick(p.x, p.y);
        const state = await V('window.__viewer3d.clipAngleEntry()');
        if (!(state?.open && state.clipId === id && state.axis === axis)) {
          throw new Error(`Double-click did not open the ${axis.toUpperCase()} arc entry: ${JSON.stringify(state)}`);
        }
        ok(`double-click opens the ${axis.toUpperCase()} arc entry`, true);
      };
      const away = await page.evaluate(() => {
        const viewer = window.__viewer3d;
        const points = [...viewer.clipArcsScreen(), ...viewer.clipHandlesScreen()];
        return [200, 400, 600, 800].flatMap((y) => [400, 550, 700, 850].map((x) => ({ x, y })))
          .find(({ x, y }) => document.elementFromPoint(x, y)?.matches('#app canvas') &&
            points.every((p) => p.behind || Math.hypot(p.x - x, p.y - y) > 16));
      });
      if (!away) throw new Error('No clear canvas point away from the gizmo');
      const exercise = async (axis, initial) => {
        const label = axis.toUpperCase();
        const axisIndex = 'xyz'.indexOf(axis);
        const check = (name, passed) => ok(`${label} arc: ${name}`, passed);
        const angleIs = async (angle) => (await clip()).rotationDeg.every((a, i) => a === (i === axisIndex ? angle : initial[i]));
        await open(axis);
        check('entry is visible, focused and empty', await field.isVisible() &&
          await field.evaluate((input) => input === document.activeElement && input.value === ''));
        check('entry names the axis and shows its current angle', await field.getAttribute('placeholder') === '0°' &&
          await field.getAttribute('aria-label') === `Clip box angle about ${label}, in degrees`);
        check('double-click leaves rotation and clip selection intact', await angleIs(0) && (await clip()).selected);
        check('double-click leaves no gesture active', await V('window.__viewer3d.gestureState().gesture === null'));
        if (axis === 'z') {
          await page.mouse.move(away.x, away.y);
          await page.waitForFunction(() => getComputedStyle(document.querySelector('#app canvas')).cursor === 'default');
          check('arc stays hot away from the pointer', (await V('window.__viewer3d.clipArcHot()')).includes(id + ':z'));
        }
        check('input uses dark control colors', await field.evaluate((input) => getComputedStyle(input).colorScheme === 'dark'));
        await page.keyboard.type(axis === 'z' ? '30' : '390');
        check('typing echoes the folded angle and axis',
          await page.locator('#clip-angle-entry .clip-angle-echo').textContent() === `= 30° · ${label}`);
        if (axis === 'z') {
          const shot = join(tmpdir(), 'aware-viewer-clip-arc-angle.png');
          await page.screenshot({ path: shot });
          ok('arc angle entry screenshot captured', readFileSync(shot).length > 1000, shot);
        }
        await page.keyboard.press('Enter');
        check('Enter commits 30° and closes', await angleIs(30) && await closed());

        await open(axis);
        check('reopening shows 30° in the placeholder', await field.getAttribute('placeholder') === '30°');
        await page.keyboard.type('45');
        await page.keyboard.press('Escape');
        check('Esc discards the draft', await angleIs(30) && await closed());
        await open(axis);
        await page.keyboard.press('Enter');
        check('empty Enter closes without changing the angle', await angleIs(30) && await closed());
        await open(axis);
        await page.keyboard.press('Delete');
        check('Delete in the entry preserves the clip', (await clip())?.id === id && await field.isVisible());
        await page.keyboard.type('abc');
        await page.keyboard.press('Enter');
        check('invalid Enter keeps the draft and alerts', await field.isVisible() && await field.inputValue() === 'abc' &&
          await field.getAttribute('aria-invalid') === 'true' &&
          await alert.textContent() === 'Type the angle in degrees, for example 15 or -30.' && await angleIs(30));
        await page.keyboard.press('Backspace');
        check('editing clears the error', await field.getAttribute('aria-invalid') === null && await alert.count() === 0);
        await page.keyboard.press('Tab');
        check('blur discards the draft and explains', await closed() && await angleIs(30) &&
          await page.getByRole('status').filter({ hasText: 'Discarded — nothing was committed. Double-click a clip box arc to type again.' }).isVisible());

        await open(axis);
        await page.keyboard.type('17.3');
        await page.keyboard.press('Enter');
        check('Enter commits 17.3° exactly', await angleIs(17.3) && await closed());
        await open(axis);
        check('double-click preserves the fractional angle and the selection', await angleIs(17.3) && (await clip()).selected);
        await page.keyboard.press('Escape');
      };
      await exercise('z', [0, 0, 0]);
      const other = await arcPoint('x') ? 'x' : (await arcPoint('y') ? 'y' : null);
      if (other) await exercise(other, [0, 0, 17.3]);
      await open('z');
      await page.keyboard.type('80');
      await V('window.__viewer3d.setSelectedClips([])');
      ok('deselecting the clip cancels entry', await closed() && !(await clip()).selected && (await clip()).rotationDeg[2] === 17.3);
      await page.evaluate((id) => window.__viewer3d.setSelectedClips([id]), id);
      await open('z');
      await V('window.__viewer3d.clearClips()');
      ok('clearing clips cancels entry', await closed() && (await V('window.__viewer3d.clipCount()')) === 0);
      ok('console clean through clip arc entry', errors.length === 0, errors.join(' | '));
    }

    // ---- the plane-patch basis guard -----------------------------------------------------------
    // Its failure mode is a VERTICAL cut and nothing else, so both orientations must be exercised.
    console.log('\nplane-patch basis (the y-up guard):');
    for (const [label, n] of [['horizontal cut (normal +Y)', [0, 1, 0]], ['vertical cut (normal +X)', [1, 0, 0]],
                              ['vertical cut (normal +Z)', [0, 0, 1]], ['oblique', [0.6, 0.2, -0.77]]]) {
      const c = await V(`window.__viewer3d.planePatchCorners([0,0,0],[${n.join(',')}])`);
      const finite = c.flat().every(Number.isFinite);
      // Every corner must lie IN the plane (dot with the normal ≈ 0) and the patch must be square.
      const inPlane = c.every((p) => near(p[0] * n[0] + p[1] * n[1] + p[2] * n[2], 0, 1e-6));
      const d = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
      const sides = [d(c[0], c[1]), d(c[1], c[2]), d(c[2], c[3]), d(c[3], c[0])];
      ok(`${label}: corners finite`, finite);
      ok(`${label}: corners coplanar with the normal`, inPlane);
      ok(`${label}: patch is square, 2×CLIP_PATCH_R`, sides.every((s) => near(s, 609.6, 0.5)), sides.map((s) => s.toFixed(1)).join(','));
    }

    // ---- the 3-click draw ----------------------------------------------------------------------
    console.log('\nclip-box draw:');
    await V("window.__viewer3d.setClipMode('box')");
    ok('the draw arms', (await V('window.__viewer3d.clipMode()')) === 'box');
    const floorY = await V('window.__viewer3d.clipDrawFloorY()');
    // The grid carries a FOOTING datum at -3000; the steel bottoms out at 0. sceneBox includes the
    // datum, so this only passes if the floor comes from the meshes.
    ok('the draw floor is the model floor, not the -3000 grid datum', near(floorY, 0, 1), `floorY=${floorY}`);
    // Two corners far apart in plan, then a height. Screen positions come from the viewer's own
    // projection so the test does not re-derive it.
    const s1 = await V('window.__viewer3d.worldToScreen([-1000,0,-1000])');
    const s2 = await V('window.__viewer3d.worldToScreen([7000,0,1000])');
    await page.mouse.click(s1.x, s1.y);
    ok('first corner accepted', (await V('window.__viewer3d.gestureState()')).draft === 'footprint');
    // A second corner sharing a plan coordinate is a zero-width footprint and must be refused.
    // Shares X with the first corner but not Z: exactly one plan extent is zero. floless's `&&`
    // would ACCEPT this and then silently commit nothing on the third click; the `||` rejects it.
    const oneAxisZero = await V('window.__viewer3d.worldToScreen([-1000,0,3000])');
    await page.mouse.click(oneAxisZero.x, oneAxisZero.y);
    ok('a second corner with one zero plan extent is refused',
      (await V('window.__viewer3d.gestureState()')).draft === 'footprint');
    await page.mouse.click(s2.x, s2.y);
    ok('second corner accepted → height stage', (await V('window.__viewer3d.gestureState()')).draft === 'height');
    // Pull the height to just under the ROOF level (4000) so the level snap is what decides the top.
    // Asserting the committed TOP is the case that was missing, and it is precisely why a snapping
    // defect could ship green: the old test only checked that all three extents were > 1 mm.
    const top = await V('window.__viewer3d.worldToScreen([3000,3960,0])');
    await page.mouse.move(top.x, top.y);
    const h = await V(`window.__viewer3d.clipHeightAt(${top.x},${top.y})`);
    ok('the height reports usable in this view', h && h.usable === true);
    ok('the height snapped to the ROOF level', h && near(h.y, 4000, 0.001), `y=${h && h.y}`);
    await page.mouse.click(top.x, top.y);
    const drawn = await V('window.__viewer3d.getClips()');
    ok('the draw committed a box', drawn.length === 1 && drawn[0].box !== null);
    if (drawn.length === 1 && drawn[0].box) {
      ok('the box starts at the floor', near(drawn[0].box.min[1], floorY, 2), `min.y=${drawn[0].box.min[1]}`);
      ok('the box TOP is the snapped level, exactly', near(drawn[0].box.max[1], 4000, 0.001), `max.y=${drawn[0].box.max[1]}`);
      ok('the box has real extent on all three axes',
        drawn[0].box.max[0] - drawn[0].box.min[0] > 1 &&
        drawn[0].box.max[1] - drawn[0].box.min[1] > 1 &&
        drawn[0].box.max[2] - drawn[0].box.min[2] > 1);
    }
    ok('committing disarms the draw', (await V('window.__viewer3d.clipMode()')) === null);

    ok('console clean through clip editing', errors.length === 0, errors.join(' | '));
    await page.close();

    // ---- #797 outline sections: what the browser actually extruded --------------------------------
    // Every authored point, taken through the RENDERED roll basis (scene space, then the viewer's
    // z-up -> y-up swap), must be a real mesh vertex at both ends of the member, and no other vertex
    // may exist: that is both "the outline is the section" and "never a rectangle".
    console.log('\noutline sections (#797):');
    const outlineView = await open('/outline.html');
    for (const [id, o] of Object.entries(OUTLINES)) {
      const frame = await outlineView.page.evaluate((memberId) => window.__viewer3d.memberFrame(memberId), id);
      const vertices = await outlineView.page.evaluate((memberId) => window.__viewer3d.memberVertices(memberId), id);
      const length = o.to.map((v, i) => v - o.from[i]);
      const expected = [];
      for (const ring of [o.outer.filter((p, i, a) => !(i === a.length - 1 && i > 0 && p[0] === a[0][0] && p[1] === a[0][1])), ...o.holes]) {
        for (const p of ring) for (const t of [0, 1]) {
          const scene = [0, 1, 2].map((i) => o.from[i] + length[i] * t + p[0] * frame.scene.x[i] + p[1] * frame.scene.y[i]);
          expected.push([scene[0], scene[2], scene[1]]);
        }
      }
      const same = (a, b) => near(a[0], b[0], 1e-6) && near(a[1], b[1], 1e-6) && near(a[2], b[2], 1e-6);
      ok(`${id}: every authored point is a rendered vertex`, expected.every((e) => vertices.some((v) => same(v, e))),
        `missing=${expected.filter((e) => !vertices.some((v) => same(v, e))).length}`);
      ok(`${id}: no vertex off the authored outline (no rectangle)`, vertices.every((v) => expected.some((e) => same(v, e))),
        `stray=${vertices.filter((v) => !expected.some((e) => same(v, e))).length}`);
    }
    ok('no console errors on outline sections', outlineView.errors.length === 0, outlineView.errors.join(' | '));
    await outlineView.page.close();

    // ---- regression: a scene with NO descriptor must still render -------------------------------
    // v0.97.0 dropped the `groups` binding in buildLegend, so the legacy list threw out of
    // renderScene and killed the whole module. That path is also the documented fallback for a
    // REJECTED descriptor, so a producer bug in the panel took the viewer down with it.
    console.log('\nlegacy legend (no descriptor):');
    const legacy = await open('/zup.html');
    ok('the viewer initialises without a legend descriptor', (await legacy.page.evaluate('window.__viewer3d.count()')) > 0);
    ok('the legacy legend renders its group rows', (await legacy.page.locator('#legend .row').count()) > 0);
    ok('no console errors on the legacy path', legacy.errors.length === 0, legacy.errors.join(' | '));
    await legacy.page.close();
  } finally {
    await browser.close();
    server.close();
  }

  console.log(`\n${failures === 0 ? 'GATE PASSED' : `GATE FAILED — ${failures} assertion(s)`}`);
  process.exit(failures === 0 ? 0 : 1);
})().catch((e) => { console.error('\nGATE ERROR:', e); process.exit(1); });
