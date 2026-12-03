import { describe, expect, it } from 'vitest';
import {
  BASIC_OPS,
  SUMMARY_FOLDS,
  createHost,
  createRegistry,
} from '@pond-ts/process';
import type { Registry } from '@pond-ts/process';
import type { Session } from '../src/index.js';
import { STUDIES } from '../src/catalog/index.js';
import type { StudyDescriptor } from '../src/catalog/index.js';
import {
  UNBRIDGED_STUDIES,
  studyOp,
  studyOps,
  studyRun,
} from '../src/process/index.js';
import { bars, columnValues, expectedColumns } from './catalog-fixture.js';

/*
 * `@pond-ts/financial/process` — every bridged study, run through a real
 * host request, must give exactly what calling the study directly gives.
 */

// Six 20-minute sessions over the fixture's 120 one-minute bars.
const sessions: Session[] = Array.from({ length: 6 }, (_, k) => ({
  date: `2026-01-0${k + 1}`,
  open: k * 20 * 60_000,
  close: (k + 1) * 20 * 60_000,
}));

// A column the four benchmark studies can read that differs from close.
const BENCH = 'open';

function inputColumn(d: StudyDescriptor, role: string): string {
  const input = d.inputs.find((i) => i.role === role)!;
  return input.default ?? BENCH;
}

function registry(): Registry {
  let r: Registry = createRegistry();
  for (const def of studyOps({ sessions })) r = r.define(def);
  return r;
}

describe('studyOps', () => {
  it('bridges every study but the four it cannot express, and drops the session pair without sessions', () => {
    const left = [
      'anchoredVwap',
      'swingIndex',
      'accumulativeSwingIndex',
      'tradeVolumeIndex',
    ];
    expect(Object.keys(UNBRIDGED_STUDIES).sort()).toEqual([...left].sort());
    const all = studyOps({ sessions }).map((d) => d.name);
    expect(all).toHaveLength(STUDIES.length - left.length);
    for (const n of left) expect(all).not.toContain(n);

    const plain = studyOps().map((d) => d.name);
    expect(plain).toHaveLength(STUDIES.length - left.length - 2);
    expect(plain).not.toContain('sessionVwap');
    expect(plain).not.toContain('pivotPoints');
  });

  it('never invents an instrument setting: the limit-move and tick-size studies are refused, not defaulted', () => {
    for (const name of [
      'swingIndex',
      'accumulativeSwingIndex',
      'tradeVolumeIndex',
    ]) {
      const d = STUDIES.find((s) => s.name === name)!;
      expect(() => studyOp(d, { sessions }), name).toThrow(/no honest default/);
    }
  });

  it('study names are unique and do not collide with the basic steps or folds', () => {
    const names = studyOps({ sessions }).map((d) => d.name);
    expect(new Set(names).size).toBe(names.length);
    const kit = [...BASIC_OPS, ...SUMMARY_FOLDS].map((d) => d.name);
    expect(names.filter((n) => kit.includes(n))).toEqual([]);
    // And the four standard folds createRegistry() pre-registers.
    for (const n of ['last', 'extremes', 'percentileRank', 'shape']) {
      expect(names).not.toContain(n);
    }
  });

  it('carries the catalog params, with an example standing in for a missing default', () => {
    const sma = studyOps().find((d) => d.name === 'sma')!;
    expect(sma.params['period']).toMatchObject({
      kind: 'integer',
      default: 20,
    });
    const rsi = studyOps().find((d) => d.name === 'rsi')!;
    expect(Object.keys(rsi.params).length).toBeGreaterThan(0);
    // balanceOfPower's optional period, and the maType that requires it, are left out.
    const bop = studyOps().find((d) => d.name === 'balanceOfPower')!;
    expect(bop.params).toEqual({});
  });

  it('refuses a session study without sessions, and anchoredVwap always', () => {
    const svwap = STUDIES.find((d) => d.name === 'sessionVwap')!;
    expect(() => studyOp(svwap)).toThrow(/needs sessions/);
    const avwap = STUDIES.find((d) => d.name === 'anchoredVwap')!;
    expect(() => studyOp(avwap, { sessions })).toThrow(/instant/);
  });

  it('every bridged study, through a host request, matches the study called directly', () => {
    const reg = registry();
    const host = createHost({ registry: reg }).add('bars', bars);
    let compared = 0;
    for (const d of STUDIES) {
      if (Object.hasOwn(UNBRIDGED_STUDIES, d.name)) continue;
      const op = reg.get(d.name) as ReturnType<typeof studyOp>;
      const inputs = d.inputs.map((i) => inputColumn(d, i.role));
      const result = host.run({
        from: 'bars',
        process: [{ op: d.name, inputs }],
        select: [{ on: { op: d.name, inputs } }],
        assemble: false,
        onError: 'throw',
      });

      // The direct call, with the same resolved params.
      const call: Record<string, unknown> = {};
      for (const [k, p] of Object.entries(op.params)) call[k] = p.default;
      for (const i of d.inputs) call[i.role] = inputColumn(d, i.role);
      if (d.anchor === 'session') call['sessions'] = sessions;
      const direct = d.run(bars, call);

      const got = Object.values(result.outputs).flat();
      const want = expectedColumns(d);
      expect(got.length, d.name).toBe(want.length);
      for (let k = 0; k < want.length; k += 1) {
        const column = result.columns![got[k]!.column]! as unknown as {
          length: number;
          read(i: number): unknown;
        };
        const cells = Array.from({ length: column.length }, (_, i) => {
          const v = column.read(i);
          return typeof v === 'number' && Number.isFinite(v) ? v : undefined;
        });
        expect(cells, `${d.name} ${want[k]}`).toEqual(
          columnValues(direct, want[k]!).map((v) =>
            v !== undefined && Number.isFinite(v) ? v : undefined,
          ),
        );
        expect(got[k]!.unit, `${d.name} unit`).toBe(
          d.outputs[k]!.unit === 'inherit' ? null : d.outputs[k]!.unit,
        );
        compared += 1;
      }
    }
    expect(compared).toBeGreaterThan(150);
  });

  it('a whole agent question: is close above its 50-bar average, and by how many percent?', () => {
    let reg: Registry = createRegistry();
    for (const def of [...studyOps(), ...BASIC_OPS, ...SUMMARY_FOLDS])
      reg = reg.define(def);
    const host = createHost({ registry: reg, units: { close: 'USD' } }).add(
      'bars',
      bars,
    );
    const result = host.run({
      from: 'bars',
      nodes: {
        avg: { op: 'sma', params: { period: 50 }, in: ['close'] },
        ratio: { op: 'divide', in: ['close', 'avg'] },
        pct: {
          op: 'scale',
          params: { factor: 100, offset: -100 },
          in: ['ratio'],
        },
        now: { op: 'last', in: ['pct'] },
        above: { op: 'compareColumns', in: ['close', 'avg'] },
        share: { op: 'shareTrue', in: ['above'] },
      },
      outputs: { now: { on: 'now' }, share: { on: 'share' } },
    } as never);
    const now = result.facts.find((f) => f.name === 'now')!;
    const closes = columnValues(bars, 'close') as number[];
    const tail = closes.slice(-50);
    const avg = tail.reduce((a, b) => a + b, 0) / 50;
    expect(now['value'] as number).toBeCloseTo(
      (closes.at(-1)! / avg - 1) * 100,
      5,
    );
    const share = result.facts.find((f) => f.name === 'share')!;
    // 71 rows carry a 50-bar average (rows 49..119).
    expect(share).toMatchObject({ of: 71 });
  });
});

describe('studyRun', () => {
  const cellsOf = (column: unknown): (number | undefined)[] => {
    const c = column as { length: number; read(i: number): unknown };
    return Array.from({ length: c.length }, (_, i) => {
      const v = c.read(i);
      return typeof v === 'number' && Number.isFinite(v) ? v : undefined;
    });
  };
  const run = (reg: Registry, spec: { op: string; inputs: string[] }) => {
    const result = createHost({ registry: reg })
      .add('bars', bars)
      .run({
        from: 'bars',
        process: [spec],
        select: [{ on: spec }],
        assemble: false,
        onError: 'throw',
      });
    return Object.values(result.outputs)
      .flat()
      .map((o) => cellsOf(result.columns![o.column]));
  };

  it("runs a study under the host's own role names, output names and op name", () => {
    const d = STUDIES.find((s) => s.name === 'bollinger')!;
    const bridged = studyOp(d);
    const own = createRegistry().define({
      ...bridged,
      name: 'bands',
      inputs: [{ role: 'input' }],
      outputs: bridged.outputs.map((o) => ({
        ...o,
        id: o.id === 'value' ? 'Value' : o.id,
      })),
      run: studyRun(d, { roles: ['input'] }),
    });
    const got = run(own, { op: 'bands', inputs: ['close'] });
    const want = run(createRegistry().define(bridged), {
      op: 'bollinger',
      inputs: ['close'],
    });
    expect(got).toHaveLength(d.outputs.length);
    expect(got).toEqual(want);
  });

  it('runs a study the bridge refuses, with a default the host chose', () => {
    const d = STUDIES.find((s) => s.name === 'swingIndex')!;
    const limit = d.params['limit']!;
    const own = createRegistry().define({
      name: 'swingIndex',
      family: d.family,
      summary: d.summary,
      params: {
        limit: { kind: 'number', default: limit.example as number, min: 0 },
      },
      inputs: d.inputs.map((i) => ({ role: i.role })),
      outputs: d.outputs.map((o) => ({ id: o.id, unit: o.unit })),
      run: studyRun(d),
    });
    const inputs = d.inputs.map((i) => inputColumn(d, i.role));
    const [got] = run(own, { op: 'swingIndex', inputs });
    const call: Record<string, unknown> = { limit: limit.example };
    for (const i of d.inputs) call[i.role] = inputColumn(d, i.role);
    const direct = d.run(bars, call);
    expect(got).toEqual(
      columnValues(direct, expectedColumns(d)[0]!).map((v) =>
        v !== undefined && Number.isFinite(v) ? v : undefined,
      ),
    );
    expect(got!.some((v) => v !== undefined)).toBe(true);
  });

  it('runs a session study under its own role names, as the bridge does', () => {
    const d = STUDIES.find((s) => s.name === 'pivotPoints')!;
    const bridged = studyOp(d, { sessions });
    const own = createRegistry().define({
      ...bridged,
      name: 'pivots',
      inputs: [{ role: 'h' }, { role: 'l' }, { role: 'c' }],
      run: studyRun(d, { sessions, roles: ['h', 'l', 'c'] }),
    });
    const got = run(own, { op: 'pivots', inputs: ['high', 'low', 'close'] });
    const want = run(createRegistry().define(bridged), {
      op: 'pivotPoints',
      inputs: ['high', 'low', 'close'],
    });
    expect(got).toHaveLength(d.outputs.length);
    expect(got).toEqual(want);
    expect(got[0]!.some((v) => v !== undefined)).toBe(true);
  });

  it('passes a param the bridge leaves out once the host declares it', () => {
    const d = STUDIES.find((s) => s.name === 'balanceOfPower')!;
    const own = createRegistry().define({
      name: 'bop',
      family: d.family,
      summary: d.summary,
      params: { period: { kind: 'integer', default: 14, min: 1 } },
      inputs: d.inputs.map((i) => ({ role: i.role })),
      outputs: [{ id: '', unit: 'ratio' }],
      run: studyRun(d),
    });
    const inputs = d.inputs.map((i) => inputColumn(d, i.role));
    const [got] = run(own, { op: 'bop', inputs });
    const call: Record<string, unknown> = { period: 14 };
    for (const i of d.inputs) call[i.role] = inputColumn(d, i.role);
    const smoothed = d.run(bars, call);
    expect(got).toEqual(
      columnValues(smoothed, expectedColumns(d)[0]!).map((v) =>
        v !== undefined && Number.isFinite(v) ? v : undefined,
      ),
    );
    // And it is not the raw ratio the bridge's op gives.
    const [raw] = run(createRegistry().define(studyOp(d)), {
      op: 'balanceOfPower',
      inputs,
    });
    expect(got).not.toEqual(raw);
  });

  it('reports a role name the op does not declare when it runs', () => {
    const d = STUDIES.find((s) => s.name === 'sma')!;
    const own = createRegistry().define({
      ...studyOp(d),
      name: 'avg',
      inputs: [{ role: 'input' }],
      run: studyRun(d, { roles: ['inptu'] }),
    });
    expect(() => run(own, { op: 'avg', inputs: ['close'] })).toThrow(
      /sma: the op has no input role 'inptu'/,
    );
  });

  it('takes an empty role list as the catalog names, as Rust does', () => {
    const d = STUDIES.find((s) => s.name === 'sma')!;
    const own = createRegistry().define({
      ...studyOp(d),
      run: studyRun(d, { roles: [] }),
    });
    expect(run(own, { op: 'sma', inputs: ['close'] })).toEqual(
      run(createRegistry().define(studyOp(d)), {
        op: 'sma',
        inputs: ['close'],
      }),
    );
  });

  it('refuses a role list of the wrong length, and a session study without sessions', () => {
    const atr = STUDIES.find((s) => s.name === 'atr')!;
    expect(() => studyRun(atr, { roles: ['x'] })).toThrow(
      /atr reads 3 input\(s\) \(high, low, close\), but 1 role name\(s\) were given/,
    );
    const svwap = STUDIES.find((s) => s.name === 'sessionVwap')!;
    expect(() => studyRun(svwap)).toThrow(/needs sessions/);
  });
});
