#!/usr/bin/env bash
# Rust 版代码卫生检查：冲突标记、残留调试宏、JSON 重复键（对齐 scripts/check-code-hygiene.cjs）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PATH=/home/allrank/orca/.cargo/bin:$PATH
failed=0
if grep -RInE '^(<<<<<<<|=======|>>>>>>>)' "$ROOT/crates" "$ROOT/Cargo.toml" --include='*.rs' --include='*.toml'; then
  echo "存在未解决的 Git 冲突标记" >&2
  failed=1
fi
# 允许 #[cfg(test)] 中 panic/assert 辅助，但禁止 dbg!/todo!/unimplemented! 留在源码。
if grep -RInE '\b(dbg|todo|unimplemented)!' "$ROOT/crates" --include='*.rs' | grep -v '/tests/' ; then
  echo "存在残留 dbg!/todo!/unimplemented! 宏" >&2
  failed=1
fi
python3 - "$ROOT" <<'PY' || failed=1
import json, sys
from pathlib import Path
root=Path(sys.argv[1])
class Dup(Exception): pass
def hook(pairs):
    seen=set(); out={}
    for k,v in pairs:
        if k in seen: raise Dup(k)
        seen.add(k); out[k]=v
    return out
bad=[]
for p in list(root.rglob('*.json')):
    if 'target' in p.parts or 'node_modules' in p.parts: continue
    try:
        json.loads(p.read_text(encoding='utf-8'), object_pairs_hook=hook)
    except Dup as e:
        bad.append(f'{p}: 重复 JSON 键 {e}')
    except Exception as e:
        bad.append(f'{p}: JSON 解析失败 {e}')
if bad:
    print('\n'.join(bad), file=sys.stderr)
    sys.exit(1)
print(f'check-hygiene: Rust source files passed; JSON duplicate-key check passed')
PY
exit "$failed"
