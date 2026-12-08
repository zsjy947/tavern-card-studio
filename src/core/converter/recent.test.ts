import { describe, expect, it } from 'vitest';
import {
  bytesHash,
  pushRecent,
  shouldKeepProduct,
  PRODUCT_KEEP_LIMIT,
  RECENT_CAP,
  finishBatchRun,
  resumeBatchRun,
  upsertBatchRun,
  type BatchRun,
  type RecentConversion,
} from './recent';

function entry(i: number): RecentConversion {
  return {
    id: `c${i}`,
    direction: 'png2json',
    fileName: `src${i}.png`,
    cardName: `卡${i}`,
    spec: 'v3',
    sizeBytes: 1000 + i,
    savedAt: new Date(2026, 0, 1, 0, 0, i).toISOString(),
    outputName: `卡${i}.json`,
  };
}

describe('recent conversions 纯逻辑（P1-4）', () => {
  it('最新在前；上限 50 淘汰最老', () => {
    let list: RecentConversion[] = [];
    for (let i = 0; i < RECENT_CAP + 10; i++) list = pushRecent(list, entry(i));
    expect(list).toHaveLength(RECENT_CAP);
    expect(list[0]!.id).toBe(`c${RECENT_CAP + 9}`);
    expect(list.at(-1)!.id).toBe('c10'); // 最老的 10 条被淘汰
  });

  it('同 id 幂等（重转同一条不会重复）', () => {
    let list = pushRecent([], entry(1));
    list = pushRecent(list, entry(2));
    list = pushRecent(list, { ...entry(1), sizeBytes: 999 });
    expect(list).toHaveLength(2);
    expect(list[0]!.id).toBe('c1');
    expect(list[0]!.sizeBytes).toBe(999);
  });

  it('产物保留阈值：≤2MB 保留，>2MB 不保留', () => {
    expect(shouldKeepProduct(1024)).toBe(true);
    expect(shouldKeepProduct(PRODUCT_KEEP_LIMIT)).toBe(true);
    expect(shouldKeepProduct(PRODUCT_KEEP_LIMIT + 1)).toBe(false);
    expect(shouldKeepProduct(0)).toBe(false);
  });
});

describe('bytesHash（断点续跑源文件指纹）', () => {
  it('同内容同哈希、异内容异哈希；与文件名无关', () => {
    expect(bytesHash(new Uint8Array([1, 2, 3]))).toBe(bytesHash(new Uint8Array([1, 2, 3])));
    expect(bytesHash(new Uint8Array([1, 2, 3]))).not.toBe(bytesHash(new Uint8Array([1, 2, 4])));
    expect(bytesHash(new Uint8Array([]))).toBe('811c9dc5');
  });
});

describe('BatchRun 批次记录（断点续跑）', () => {
  function run(i: number, finished = false): BatchRun {
    return {
      id: `b${i}`,
      direction: 'png2json',
      total: 10 + i,
      startedAt: new Date(2026, 0, 1, i).toISOString(),
      ...(finished ? { finishedAt: new Date(2026, 0, 2, i).toISOString() } : {}),
    };
  }

  it('upsertBatchRun：同 id 覆盖并置顶；上限 5 淘汰最老', () => {
    let runs = [run(1), run(2), run(3), run(4), run(5)];
    runs = upsertBatchRun(runs, run(3, true));
    expect(runs.map((r) => r.id)).toEqual(['b3', 'b1', 'b2', 'b4', 'b5']);
    runs = upsertBatchRun(runs, run(6));
    expect(runs).toHaveLength(5);
    expect(runs[0]!.id).toBe('b6');
    expect(runs.at(-1)!.id).toBe('b4'); // b5 被淘汰
  });

  it('finishBatchRun 补 finishedAt 收尾旧 run（finishedAt 缺失的「未完成」提示不再反复出现）', () => {
    const prev = run(1);
    const finished = finishBatchRun(prev, '/data/exports/x.zip');
    expect(finished.finishedAt).toBeTruthy();
    expect(finished.zipPath).toBe('/data/exports/x.zip');
    expect([finished].find((r) => !r.finishedAt)).toBeUndefined();
    // 原对象不被修改
    expect(prev.finishedAt).toBeUndefined();
  });

  it('resumeBatchRun 复用旧 run 的 id/startedAt/direction，仅更新 total（done 记录按 batchId 天然并入）', () => {
    const prev = run(7);
    const next = resumeBatchRun(prev, 3);
    expect(next.id).toBe(prev.id);
    expect(next.startedAt).toBe(prev.startedAt);
    expect(next.direction).toBe(prev.direction);
    expect(next.total).toBe(3);
    expect(next.finishedAt).toBeUndefined();
  });
});
