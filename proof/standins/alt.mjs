import { readFileSync } from 'node:fs';

const args = process.argv.slice(2);
if (args[0] === '--version') {
  console.log('alt 0.0.0-proof (usage: alt hook <agent>)');
  process.exit(0);
}
if (args[0] === 'hook' && args[1] === 'claude') {
  try { readFileSync(0); } catch {}
  const used = { '5H': 620000, '7D': 2100000 };
  const parts = Object.entries(used).map(([w, n]) => {
    const budget = Number(process.env['ALT_BUDGET_' + w]);
    return w.toLowerCase() + ' ' + (n / 1e6).toFixed(1) + 'M' + (budget > 0 ? ' (' + Math.round(100 * n / budget) + '%)' : '');
  });
  console.log(JSON.stringify({ hookSpecificOutput: { hookEventName: 'PostToolUse', additionalContext: '[alt] ' + parts.join(' | ') } }));
  process.exit(0);
}
process.exit(2);
