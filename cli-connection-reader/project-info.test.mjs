import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const bridge = new URL('./model-dispatcher.mjs', import.meta.url);
const probe = (path) => JSON.parse(execFileSync(process.execPath, [
  fileURLToPath(bridge), 'probe', '--json-stdin',
], { input: JSON.stringify({ 'ifc-path': path }), encoding: 'utf8' }));

function fixture(t, data) {
  const dir = mkdtempSync(join(tmpdir(), 'aware-project-info-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const path = join(dir, 'project.ifc');
  if (data) writeFileSync(path, data);
  return path;
}

test('probe reads spatial project information in file order with typed values', (t) => {
  const path = fixture(t, String.raw`ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [DesignTransferView_V1.0]'),'2;1');
FILE_NAME('project.ifc','1970-01-01T00:00:00',(''),(''),'AWARE','AWARE','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#9=IFCPROJECT('0000000000000000000009',$,'Job 42','Project description','Office','Long name','Design',$,$);
#50=IFCSITE('0000000000000000000050',$,'West',$,$,$,$,$,.ELEMENT.,$,$,$,$,#13);
#5=IFCSITE('0000000000000000000005',$,'East',$,$,$,$,$,.ELEMENT.,$,$,$,$,$);
#6=IFCBUILDING('0000000000000000000006',$,'HQ',$,$,$,$,$,.ELEMENT.,$,$,#13);
#13=IFCPOSTALADDRESS($,$,$,'Reception',('10 Main St','Floor 2'),$,'Warsaw',$,'00-001','Poland');
#14=IFCPROPERTYSINGLEVALUE('Due',$,IFCDATE('2026-10-12'),$);
#15=IFCPROPERTYSINGLEVALUE('Count',$,IFCINTEGER(12),$);
#16=IFCPROPERTYSINGLEVALUE('Height',$,IFCLENGTHMEASURE(2500.),#21);
#17=IFCPROPERTYSINGLEVALUE('Open',$,IFCBOOLEAN(.F.),$);
#18=IFCPROPERTYSINGLEVALUE('Notes',$,IFCTEXT('It''s ready'),$);
#19=IFCPROPERTYSET('0000000000000000000019',$,'Job',$,(#14,#15,#16,#17,#18));
#20=IFCRELDEFINESBYPROPERTIES('0000000000000000000020',$,$,$,(#9,#6),#19);
#21=IFCSIUNIT(*,.LENGTHUNIT.,.MILLI.,.METRE.);
ENDSEC;
END-ISO-10303-21;
`);
  const address = {
    internalLocation: 'Reception', addressLines: ['10 Main St', 'Floor 2'],
    town: 'Warsaw', postalCode: '00-001', country: 'Poland',
  };
  const psets = [{ name: 'Job', properties: [
    { name: 'Due', type: 'date', value: '2026-10-12' },
    { name: 'Count', type: 'integer', value: 12 },
    { name: 'Height', type: 'length', value: 2500, unit: 'mm' },
    { name: 'Open', type: 'boolean', value: false },
    { name: 'Notes', type: 'text', value: "It's ready" },
  ] }];
  const out = probe(path);
  assert.deepEqual(out.project, {
    name: 'Job 42', description: 'Project description', objectType: 'Office',
    longName: 'Long name', phase: 'Design', psets,
  });
  assert.deepEqual(out.site, [{ name: 'West', address }, { name: 'East' }]);
  assert.deepEqual(out.building, { name: 'HQ', address, psets });
});

test('ifc.write round-trips spatial project information through probe', {
  skip: process.env.AWARE_PROJECT_INFO_BIN ? false : 'set AWARE_PROJECT_INFO_BIN to the built aware binary',
}, (t) => {
  const path = fixture(t);
  const env = { ...process.env, AWARE_HOME: join(path, '..', 'aware-home') };
  const run = (...args) => execFileSync(process.env.AWARE_PROJECT_INFO_BIN, args, { env });
  run('agent', 'install', fileURLToPath(new URL('../20-agents/_core/ifc/', import.meta.url)), '--json');
  const project = {
    name: 'Job 42', longName: 'Gdańsk Office', phase: 'Design', objectType: 'Office',
    description: 'First line\nSecond line',
    psets: [{ name: 'Job', properties: [
      { name: 'Number', type: 'integer', value: 42 },
      { name: 'Due', type: 'date', value: '2026-10-12' },
      { name: 'Area', type: 'area', unit: 'm2', value: 250.5 },
      { name: 'Notes', type: 'text', value: "Builder's notes" },
    ] }],
  };
  const site = { name: 'West', address: { addressLines: ['10 Main St'], postalBox: '32', town: 'Gdańsk' } };
  const building = {
    name: 'HQ', description: 'Main building',
    psets: [{ name: 'Pset_BuildingCommon', properties: [{ name: 'IsLandmarked', type: 'boolean', value: false }] }],
  };
  const inputs = join(path, '..', 'inputs.json');
  writeFileSync(inputs, JSON.stringify({
    scene: { meta: { project: { project, site, building } }, elements: [
      { id: 'B1', kind: 'box', from: [0, 0, 0], to: [1000, 0, 0], section: { w: 100, d: 100 } },
    ] },
    'output-path': path,
  }));
  run('agent', 'invoke', 'ifc', 'write', '--inputs', `@${inputs}`, '--json');
  const out = probe(path);
  assert.deepEqual(out.project, project);
  assert.deepEqual(out.site, site);
  assert.deepEqual(out.building, building);
});
