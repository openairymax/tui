#!/bin/sh
# SPDX-FileCopyrightText: 2025-2026 SPHARX Ltd.
# SPDX-License-Identifier: AGPL-3.0-or-later OR Apache-2.0

# 未知工具隐藏门禁（0.1.21 X6-03b）。
#
# D-11 裁决：未登记工具不得回退为「未知工具（已隐藏）」——隐藏会让用户
# 失去「模型调用了什么」的唯一线索。正确行为是以原始 tool_id 标注
# （[Sub <id> Agent]），由 panels/chat/block.rs 的兜底渲染保证。
#
# 本门禁统计源码内「隐藏未知工具」的残留模式，要求恒为 0：一旦有人
# 重新引入隐藏分支或字面量，门禁立即失败。
#
# 用法：
#   sh scripts/gate/unknown-tool-hidden.sh          校验
#   sh scripts/gate/unknown-tool-hidden.sh --list   打印当前计数

set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
BASE="$ROOT/scripts/gate/unknown-tool-hidden.baseline"
SEARCH="$ROOT/src"

# 未知工具隐藏模式：精确到「未知工具（已隐藏）」短语与专用枚举/方法名。
# 不收宽到裸「已隐藏」：记忆面板「较新 N 条已隐藏」是正常的列表提示，不属本门禁。
PATTERNS='未知工具（已隐藏）|未知工具\\(已隐藏\\)|unknown_tool_hidden|hidden_unknown|hide_unknown|UnknownTool::Hidden'

count() {
    grep -rn --include='*.rs' -E "$PATTERNS" $SEARCH 2>/dev/null |
        grep -v -E ':[0-9]+:[[:space:]]*//' |
        wc -l | tr -d ' \t'
}

base_of() {
    awk -v key="$1" '$1 == key { print $2; hit = 1 } END { if (!hit) print 0 }' "$BASE"
}

if [ ! -d "$ROOT/src" ]; then
    echo "门禁: 找不到源码目录 $ROOT/src" >&2
    exit 2
fi

if [ "${1:-}" = "--list" ]; then
    printf '%-24s %s\n' unknown-tool-hidden "$(count)"
    exit 0
fi

if [ ! -f "$BASE" ]; then
    echo "门禁: 缺少基线文件 $BASE（缺失即失败）" >&2
    exit 2
fi

now=$(count)
was=$(base_of unknown-tool-hidden)

if [ "$now" -gt "$was" ]; then
    echo "门禁: 未知工具隐藏增长 $was -> $now" >&2
    grep -rn --include='*.rs' -E "$PATTERNS" $SEARCH 2>/dev/null |
        grep -v -E ':[0-9]+:[[:space:]]*//' >&2
    echo "门禁失败：未知工具须保留原始 tool_id 展示（D-11 / X6-03b），不得隐藏。" >&2
    exit 1
fi

echo "门禁通过：未知工具隐藏为 $now（基线 $was）。"
