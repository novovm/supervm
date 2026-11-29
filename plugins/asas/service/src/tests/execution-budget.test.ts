import test from 'node:test';
import assert from 'node:assert/strict';
import { ExecutionBudget } from '../codex/execution-budget';

test('Codex execution budget excludes remote human/tool waits without resetting spent inference time', t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let now = 0;
  const advance = (ms: number) => { now += ms; t.mock.timers.tick(ms); };
  const budget = new ExecutionBudget(180, () => now);
  try {
    advance(100);
    const resume = budget.pause();
    advance(10000); assert.equal(budget.signal.aborted, false);
    resume(); advance(79); assert.equal(budget.signal.aborted, false);
    advance(1); assert.equal(budget.signal.aborted, true);
    assert.match(String(budget.signal.reason), /active execution timed out/);
    resume(); assert.equal(budget.signal.aborted, true);
  } finally { budget.dispose(); }
});

test('nested remote calls resume the budget only after every wait settles and disposal clears timers', t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let now = 0;
  const advance = (ms: number) => { now += ms; t.mock.timers.tick(ms); };
  const budget = new ExecutionBudget(100, () => now);
  advance(40);
  const first = budget.pause(), second = budget.pause();
  advance(1000); first(); advance(1000); assert.equal(budget.signal.aborted, false);
  second(); advance(59); assert.equal(budget.signal.aborted, false);
  budget.dispose(); advance(10000); assert.equal(budget.signal.aborted, false);
});
