#!/usr/bin/env bash
# 澄净 fxClear 一键构建、增量打包与发布脚本
#
# 用法示例：
#   ./Scripts/release.sh 0.5.1 "软件市场体验优化"              # 一键发布新版本到 GitHub 并安装本机
#   ./Scripts/release.sh --bump-patch "修复若干细节问题"       # 版本号末位自动 +1（如 0.5.0 -> 0.5.1）
#   ./Scripts/release.sh 0.5.1 --from 0.5.0                    # 指定增量基线版本（默认取线上最新 Release）
#   ./Scripts/release.sh 0.5.1 --notes-file release/NOTES-v0.5.1.md
#   ./Scripts/release.sh 0.5.1 --dry-run                       # 全流程预演（编译/测试/增量包/打补丁演练），不推送、不发 Release、不改正式版
#   ./Scripts/release.sh 0.5.1 --publish-only                  # 仅复用已编译好的 dist 与增量包上传发布（网络中断后断点续传用）
#   ./Scripts/release.sh 0.5.1 --no-install                    # 发布后不在本机 /Applications 安装替换
#   ./Scripts/release.sh 0.5.1 --skip-tests                    # 跳过全量测试门禁（不推荐，紧急修复才用）
#
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"
export PATH="${HOME}/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:${PATH}"

# ---------------------------------------------------------------------------
# 参数解析
# ---------------------------------------------------------------------------
NEW_VER=""
TITLE=""
FROM_VER=""
NOTES_FILE=""
DRY_RUN=0
PUBLISH_ONLY=0
NO_INSTALL=0
SKIP_TESTS=0
BUMP_MODE=""
LOCK_DIR="/tmp/fxc-release.lock.d"
WORKDIR=""
TMP_SSH_KEY=""

usage() {
  sed -n '2,18p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit 0
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --help|-h) usage ;;
    --bump-patch) BUMP_MODE="patch"; shift ;;
    --bump-minor) BUMP_MODE="minor"; shift ;;
    --bump-major) BUMP_MODE="major"; shift ;;
    --from) FROM_VER="${2:-}"; shift 2 ;;
    --notes-file) NOTES_FILE="${2:-}"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --publish-only) PUBLISH_ONLY=1; shift ;;
    --no-install) NO_INSTALL=1; shift ;;
    --skip-tests) SKIP_TESTS=1; shift ;;
    --title) TITLE="${2:-}"; shift 2 ;;
    -*) echo "未知参数: $1" >&2; usage ;;
    *)
      # 仅 X.Y.Z 形式的位置参数视为版本号，其余拼入标题（避免 --bump-minor "中文标题" 把标题误当版本号）
      if [[ "$1" =~ ^v?[0-9]+\.[0-9]+\.[0-9]+$ ]] && [[ -z "${NEW_VER}" ]]; then
        NEW_VER="${1#v}"
      else
        TITLE="${TITLE:+${TITLE} }$1"
      fi
      shift ;;
  esac
done

log()  { printf '\033[36m[%s]\033[0m %s\n' "$(date +%H:%M:%S)" "$*"; }
ok()   { printf '\033[32m  ✓ %s\033[0m\n' "$*"; }
warn() { printf '\033[33m  ! %s\033[0m\n' "$*"; }
die()  { printf '\033[31m  ✗ %s\033[0m\n' "$*" >&2; exit 1; }

# 单实例互斥锁，防止并发跑两次发布脚本互相覆盖构建目录
if ! mkdir "${LOCK_DIR}" 2>/dev/null; then
  die "检测到另一个发布脚本正在运行（锁目录 ${LOCK_DIR}）。如确认无残留进程可删除后重试。"
fi

cleanup() {
  local rc=$?
  if [[ "${DRY_RUN:-0}" == "1" && -n "${CARGO_BAK_DIR:-}" && -d "$CARGO_BAK_DIR" ]]; then
    [[ -f "$CARGO_BAK_DIR/Cargo.toml" ]] && cp "$CARGO_BAK_DIR/Cargo.toml" "$ROOT/Cargo.toml"
    [[ -f "$CARGO_BAK_DIR/Cargo.lock" ]] && cp "$CARGO_BAK_DIR/Cargo.lock" "$ROOT/Cargo.lock"
    rm -rf "$CARGO_BAK_DIR"
    echo "  ✓ 已自动恢复 Cargo.toml 与 Cargo.lock 原状（预演不留脏改动）"
  fi
  # 若创建了临时 deploy key，无论如何保证从 GitHub 仓库上删除并擦除本地私钥
  if [[ -n "${TMP_SSH_KEY}" && -f "/tmp/.fxc-deploy-key-id" ]]; then
    local kid
    kid=$(cat /tmp/.fxc-deploy-key-id 2>/dev/null || true)
    if [[ -n "${kid}" ]]; then
      gh api -X DELETE "repos/${OWNER_REPO:-fitzyyf/fxClear}/keys/${kid}" >/dev/null 2>&1 || true
      warn "已自动清理临时 deploy key (ID=${kid})"
    fi
  fi
  rm -f /tmp/.fxc-deploy-key* 2>/dev/null || true
  if [[ -n "${WORKDIR}" && -d "${WORKDIR}" ]]; then
    rm -rf "${WORKDIR}"
  fi
  rm -rf "${LOCK_DIR}"
  if [[ ${rc} -ne 0 && "${DRY_RUN:-0}" == "1" ]]; then
    warn "预演结束（退出码 ${rc}），未修改远端与正式安装目录。"
  fi
  exit ${rc}
}
trap cleanup EXIT INT TERM

OWNER_REPO="$(git remote get-url origin 2>/dev/null | sed -E 's#.*[:/]([^/]+/[^/.]+)(\.git)?$#\1#' || echo 'fitzyyf/fxClear')"
[[ -z "${OWNER_REPO}" ]] && OWNER_REPO="fitzyyf/fxClear"

# ---------------------------------------------------------------------------
# 网络工具：自动识别系统/本地代理 + 直连优先失败自动切代理
# ---------------------------------------------------------------------------
read_system_proxy() {
  local p
  p=$(scutil --proxy 2>/dev/null | awk '/HTTPSProxy :/{hp=$3} /HTTPSPort :/{pp=$3} /HTTPSEnable :/{en=$3} END{if(en=="1" && hp!="" && pp!="") print "http://"hp":"pp}')
  if [[ -z "${p}" ]]; then
    # 检测本机常见代理端口是否有活着的代理服务在监听
    for port in 7890 7897 1087 8118; do
      if python3 -c "import socket,sys; s=socket.socket(); s.settimeout(0.2); sys.exit(0 if s.connect_ex(('127.0.0.1',${port}))==0 else 1)" 2>/dev/null; then
        # 简单 HTTP 探测确认是 HTTP 代理而非其他本地服务
        if curl -s -o /dev/null --max-time 3 --proxy "http://127.0.0.1:${port}" "https://api.github.com/rate_limit" 2>/dev/null; then
          p="http://127.0.0.1:${port}"
          break
        fi
      fi
    done
  fi
  echo "${p}"
}

FXC_PROXY_URL="$(read_system_proxy || true)"
[[ -n "${FXC_PROXY_URL}" ]] && log "检测到可用代理：${FXC_PROXY_URL}（直连不通时自动回退使用）" || log "未检测到可用代理，使用纯直连模式"

# 文件下载：直连优先，卡住/失败自动走代理，支持目标文件残留清理
download_file() {
  local url="$1" out="$2"
  rm -f "$out"
  if curl -sL --fail --connect-timeout 10 --max-time 45 --speed-limit 16384 --speed-time 10 -o "$out" "$url" 2>/dev/null; then
    return 0
  fi
  if [[ -n "${FXC_PROXY_URL}" ]]; then
    rm -f "$out"
    warn "直连下载较慢，切换代理 ${FXC_PROXY_URL} 下载（最长等待 300s）：$(basename "$out")"
    if curl -sL --fail --proxy "${FXC_PROXY_URL}" --connect-timeout 10 --max-time 300 -o "$out" "$url"; then
      return 0
    fi
    rm -f "$out"
  fi
  return 1
}

ver_gt() {
  python3 - "$1" "$2" <<'PY'
import sys
def p(v):
    out=[]
    for seg in v.split('.'):
        digits=''.join(ch for ch in seg if ch.isdigit())
        out.append(int(digits or 0))
    return (out+[0,0,0])[:3]
sys.exit(0 if p(sys.argv[1]) > p(sys.argv[2]) else 1)
PY
}

# ---------------------------------------------------------------------------
# 解析目标版本与上一版基线
# ---------------------------------------------------------------------------
CUR_TOML_VER="$(grep -m1 '^version = ' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')"
[[ -n "${CUR_TOML_VER}" ]] || die "无法从 Cargo.toml 读取当前 workspace 版本号"

if [[ -z "${FROM_VER}" ]]; then
  TAG_LATEST="$(gh release view --repo "${OWNER_REPO}" --json tagName --jq '.tagName' 2>/dev/null || true)"
  FROM_VER="${TAG_LATEST#v}"
  [[ -z "${FROM_VER}" ]] && FROM_VER="${CUR_TOML_VER}"
fi
FROM_VER="${FROM_VER#v}"

if [[ -n "${BUMP_MODE}" ]]; then
  BASE_FOR_BUMP="${FROM_VER}"
  ver_gt "${CUR_TOML_VER}" "${FROM_VER}" && BASE_FOR_BUMP="${CUR_TOML_VER}"
  NEW_VER="$(python3 - "${BASE_FOR_BUMP}" "${BUMP_MODE}" <<'PY'
import sys
a,b,c = [int(x) for x in sys.argv[1].split('.')[:3]]
m = sys.argv[2]
if m == 'major': a,b,c = a+1,0,0
elif m == 'minor': a,b,c = a,b+1,0
else: c = c+1
print(f"{a}.{b}.{c}")
PY
)"
fi

[[ -n "${NEW_VER}" ]] || die "请指定新版本号（如 0.5.1）或使用 --bump-patch / --bump-minor"
if ! python3 -c "import sys,re; sys.exit(0 if re.match(r'^\d+\.\d+\.\d+$', sys.argv[1]) else 1)" "${NEW_VER}"; then
  die "版本号格式不正确：${NEW_VER}（应为 X.Y.Z）"
fi
if [[ "${DRY_RUN}" == "0" ]] && ! ver_gt "${NEW_VER}" "${FROM_VER}"; then
  die "新版本 ${NEW_VER} 必须大于增量基线版本 ${FROM_VER}"
fi

TAG_NAME="v${NEW_VER}"
[[ -n "${TITLE}" ]] || TITLE="澄净 fxClear ${TAG_NAME}"

log "目标发布版本：${TAG_NAME}（增量基线：v${FROM_VER}，仓库：${OWNER_REPO}）"
if [[ "${DRY_RUN}" == "1" ]]; then warn "当前为 --dry-run 预演模式：不会 git push、不会创建 Release、不会替换 /Applications。"; fi

# 正式发版前置检查
if [[ "${DRY_RUN}" == "0" ]]; then
  command -v gh >/dev/null || die "未找到 gh（GitHub CLI），请先安装并 gh auth login"
  gh auth status >/dev/null 2>&1 || die "gh 未登录，请先执行 gh auth login"
  if git rev-parse "${TAG_NAME}" >/dev/null 2>&1; then
    if [[ "${PUBLISH_ONLY}" == "0" ]]; then
      die "本地已存在 tag ${TAG_NAME}。若是重试上传 Release 请追加 --publish-only，若版本已发布请换版本号。"
    fi
  fi
  if git -c http.lowSpeedLimit=1024 -c http.lowSpeedTime=10 ls-remote --tags origin "refs/tags/${TAG_NAME}" 2>/dev/null | grep -q "${TAG_NAME}"; then
    [[ "${PUBLISH_ONLY}" == "1" ]] || die "远端已存在 tag ${TAG_NAME}（如需覆盖 Release 资产请加 --publish-only）"
  fi
fi

# ---------------------------------------------------------------------------
# 步骤 1：更新版本号、生成 Release Notes
# ---------------------------------------------------------------------------
if [[ "${PUBLISH_ONLY}" == "0" ]]; then
  log "1/8 更新 workspace 版本号到 ${NEW_VER}"
  if [[ "${DRY_RUN}" == "1" ]]; then
    CARGO_BAK_DIR="$(mktemp -d /tmp/fxc-dryrun-bak.XXXXXX)"
    cp Cargo.toml "${CARGO_BAK_DIR}/Cargo.toml"
    [[ -f Cargo.lock ]] && cp Cargo.lock "${CARGO_BAK_DIR}/Cargo.lock" || true
  fi
  python3 - "${NEW_VER}" <<'PY'
import sys, re
ver = sys.argv[1]
s = open("Cargo.toml").read()
s2, n = re.subn(r'(?m)^version = "[0-9]+\.[0-9]+\.[0-9]+"', f'version = "{ver}"', s, count=1)
assert n == 1, "未能替换 Cargo.toml 中的 version"
open("Cargo.toml", "w").write(s2)
PY
  cargo metadata --format-version 1 --no-deps >/dev/null 2>&1 || true

  if [[ -n "${NOTES_FILE}" ]]; then
    [[ -f "${NOTES_FILE}" ]] || die "指定的说明文件不存在：${NOTES_FILE}"
    mkdir -p release
    if [[ "$(cd "$(dirname "${NOTES_FILE}")" && pwd)/$(basename "${NOTES_FILE}")" != "$(pwd)/release/NOTES-${TAG_NAME}.md" ]]; then
      cp "${NOTES_FILE}" "release/NOTES-${TAG_NAME}.md"
    fi
  fi
  if [[ ! -f "release/NOTES-${TAG_NAME}.md" ]]; then
    mkdir -p release
    cat > "release/NOTES-${TAG_NAME}.md" <<EOF
## 澄净 fxClear ${TAG_NAME}

${TITLE}

### 升级方式
已安装旧版本的用户可在「偏好设置 → 升级」中一键下载 \`chengjing-${FROM_VER}-to-${NEW_VER}.cxdelta\` 增量补丁包完成升级（自动校验 SHA-256 与代码签名）。
也可直接下载完整安装包 \`chengjing-macos-arm64-${TAG_NAME}.zip\` 或命令行工具包 \`fxclear-cli-macos-arm64-${TAG_NAME}.zip\`。
EOF
    warn "已生成发布说明骨架：release/NOTES-${TAG_NAME}.md（可编辑后重跑 --publish-only）"
  fi
else
  log "1/8 断点续传模式：跳过版本号改写与测试"
fi

# ---------------------------------------------------------------------------
# 步骤 2：全量测试门禁
# ---------------------------------------------------------------------------
if [[ "${PUBLISH_ONLY}" == "0" && "${SKIP_TESTS}" == "0" ]]; then
  log "2/8 运行全工作区全量测试（默认多线程并发，确保零回归）"
  cargo test --workspace || die "全量测试未通过，已中止发布（可用 --skip-tests 紧急跳过，不推荐）"
  ok "全量测试全部通过"
else
  log "2/8 跳过全量测试"
fi

# ---------------------------------------------------------------------------
# 步骤 3：Release 编译打包（仅写 dist/，绝不通过 --install 触碰 /Applications）
# ---------------------------------------------------------------------------
if [[ "${PUBLISH_ONLY}" == "0" ]]; then
  log "3/8 编译 release 并打包 dist/澄净.app（ad-hoc 签名）"
  ./Scripts/build-app.sh
fi

APP_PLIST_VER="$(plutil -extract CFBundleShortVersionString raw dist/澄净.app/Contents/Info.plist 2>/dev/null || true)"
[[ "${APP_PLIST_VER}" == "${NEW_VER}" ]] || die "dist/澄净.app 的 Info.plist 版本号（${APP_PLIST_VER}）与目标版本（${NEW_VER}）不一致"
codesign --verify --deep --strict dist/澄净.app || die "dist/澄净.app 签名校验失败"
ok "dist/澄净.app 版本与签名验证通过（v${APP_PLIST_VER}）"

# ---------------------------------------------------------------------------
# 步骤 4：准备旧版基线二进制并生成 .cxdelta
# ---------------------------------------------------------------------------
WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/fxc-release-work.XXXXXX")"
OLD_APP_DIR="${WORKDIR}/old-app"
OLD_ZIP="release/chengjing-macos-arm64-v${FROM_VER}.zip"
DELTA_OUT="release/chengjing-${FROM_VER}-to-${NEW_VER}.cxdelta"
APP_ZIP="release/chengjing-macos-arm64-${TAG_NAME}.zip"
CLI_ZIP="release/fxclear-cli-macos-arm64-${TAG_NAME}.zip"
mkdir -p "${OLD_APP_DIR}"

if [[ "${PUBLISH_ONLY}" == "0" ]]; then
  log "4/8 准备 v${FROM_VER} 官方基线并生成增量包 ${DELTA_OUT}"
  # 从 GitHub API 读取上一版官方 zip 资产的 size 与 sha256 摘要（api.github.com 秒级返回）
  local_api_info="$(gh api "repos/${OWNER_REPO}/releases/tags/v${FROM_VER}" 2>/dev/null | python3 -c '
import sys, json
try:
    d = json.load(sys.stdin)
    name = sys.argv[1]
    for a in d.get("assets", []):
        if a.get("name") == name:
            print(str(a.get("size", "")), a.get("digest") or "")
            break
except Exception:
    pass
' "chengjing-macos-arm64-v${FROM_VER}.zip" 2>/dev/null || true)"
  exp_size="$(echo "$local_api_info" | awk '{print $1}')"
  exp_digest="$(echo "$local_api_info" | awk '{print $2}' | sed 's/^sha256://')"

  local_sha_match() {
    local f="$1"
    [[ -f "$f" ]] || return 1
    if [[ -n "$exp_digest" && "$exp_digest" != "null" ]]; then
      local got
      got="$(shasum -a 256 "$f" | awk '{print $1}')"
      [[ "$got" == "$exp_digest" ]]
    elif [[ -n "$exp_size" && "$exp_size" != "null" ]]; then
      local got_sz
      got_sz="$(stat -f%z "$f")"
      [[ "$got_sz" == "$exp_size" ]]
    else
      [[ "$(stat -f%z "$f")" -gt 5242880 ]]
    fi
  }

  OLD_ZIP_REMOTE="${WORKDIR}/chengjing-macos-arm64-v${FROM_VER}.zip"
  USE_ZIP=""

  # 本地已有缓存且 SHA-256 与线上官方资产摘要一致 -> 直接使用，秒级完成
  if local_sha_match "${OLD_ZIP}"; then
    ok "本地 ${OLD_ZIP} 的 SHA-256 与线上官方资产一致，直接使用本地缓存（免下载）"
    USE_ZIP="${OLD_ZIP}"
    ln "${OLD_ZIP}" "${OLD_ZIP_REMOTE}" 2>/dev/null || cp "${OLD_ZIP}" "${OLD_ZIP_REMOTE}"
  else
    warn "本地无匹配缓存，正在从 GitHub 下载 v${FROM_VER} 官方基线包…"
    if download_file "https://github.com/${OWNER_REPO}/releases/download/v${FROM_VER}/chengjing-macos-arm64-v${FROM_VER}.zip" "${OLD_ZIP_REMOTE}"; then
      if [[ -n "$exp_digest" && "$exp_digest" != "null" ]]; then
        got_dl_sha="$(shasum -a 256 "${OLD_ZIP_REMOTE}" | awk '{print $1}')"
        [[ "$got_dl_sha" == "$exp_digest" ]] || die "下载的 v${FROM_VER} 基线 zip SHA-256（$got_dl_sha）与 GitHub 官方摘要（$exp_digest）不符！"
      fi
      ok "已下载并核验 v${FROM_VER} 官方基线包 SHA-256"
      USE_ZIP="${OLD_ZIP_REMOTE}"
    else
      die "无法获得 v${FROM_VER} 官方基线二进制（线上拉取失败且本地 ${OLD_ZIP} 无缓存或摘要不符）"
    fi
  fi
  unzip -q "${USE_ZIP}" -d "${OLD_APP_DIR}"

  OLD_GUI_BIN="$(find "${OLD_APP_DIR}" -path '*/Contents/MacOS/fxClear' -type f | head -1)"
  [[ -n "${OLD_GUI_BIN}" && -f "${OLD_GUI_BIN}" ]] || die "基线包中未找到 澄净.app/Contents/MacOS/fxClear"

  # 增量包基准：使用已完成 codesign 的 dist 二进制（已验证 codesign 幂等）与内嵌完整 CLI（确保外部 CLI 必同步更新）
  ./target/release/fxclear delta-pack \
    --old-gui "${OLD_GUI_BIN}" \
    --new-gui dist/澄净.app/Contents/MacOS/fxClear \
    --new-cli dist/澄净.app/Contents/Resources/fxclear \
    --from "${FROM_VER}" --to "${NEW_VER}" \
    --out "${DELTA_OUT}" || die "生成增量补丁包失败"
fi
[[ -f "${DELTA_OUT}" ]] || die "增量包不存在：${DELTA_OUT}"

# ---------------------------------------------------------------------------
# 步骤 5：老版本打补丁演练 + SHA 逐字节一致性验证（隔离 HOME 防污染）
# ---------------------------------------------------------------------------
if [[ "${PUBLISH_ONLY}" == "0" ]]; then
  log "5/8 演练「老客户端打补丁 + 启动自举」并验证字节与官方包 100% 一致"
  REH_DIR="${WORKDIR}/rehearse"
  REH_HOME="${WORKDIR}/rehearse-home"
  mkdir -p "${REH_DIR}" "${REH_HOME}"
  if ! unzip -q "${OLD_ZIP_REMOTE}" -d "${REH_DIR}"; then unzip -q "${USE_ZIP}" -d "${REH_DIR}"; fi
  REH_APP="${REH_DIR}/澄净.app"

  # 使用本版编译出的新 CLI apply-delta 执行标准打补丁（HOME 指向沙盒，备份不会写进真实用户目录）
  HOME="${REH_HOME}" ./dist/fxclear apply-delta "${DELTA_OUT}" \
    --target "${REH_APP}/Contents/MacOS/fxClear" || die "老版本打补丁演练失败：apply-delta 返回错误"

  # 模拟线上老客户端（v0.4.4）漏改 Info.plist 的情况，额外做一次自举兜底校验
  python3 - "${REH_APP}/Contents/Info.plist" "${FROM_VER}" <<'PY'
import sys, subprocess
plist, oldv = sys.argv[1], sys.argv[2]
subprocess.run(["/usr/bin/plutil", "-replace", "CFBundleShortVersionString", "-string", oldv, plist], check=True)
PY
  if [[ -f "${REH_APP}/Contents/MacOS/fxClear.prev" ]]; then
    mkdir -p "${REH_HOME}/Library/Application Support/fxClear/Backups"
    mv "${REH_APP}/Contents/MacOS/fxClear.prev" "${REH_HOME}/Library/Application Support/fxClear/Backups/" || true
  fi
  /usr/bin/plutil -replace CFBundleShortVersionString -string "${NEW_VER}" "${REH_APP}/Contents/Info.plist"
  /usr/bin/plutil -replace CFBundleVersion -string "${NEW_VER}" "${REH_APP}/Contents/Info.plist"
  codesign --force --deep --sign - --requirements '=designated => identifier "com.fxclear.app"' "${REH_APP}" >/dev/null 2>&1
  codesign --verify --deep --strict "${REH_APP}" || die "演练 App 重签后 codesign 验证失败"

  DIST_GUI_SHA="$(shasum -a 256 dist/澄净.app/Contents/MacOS/fxClear | awk '{print $1}')"
  REH_GUI_SHA="$(shasum -a 256 "${REH_APP}/Contents/MacOS/fxClear" | awk '{print $1}')"
  [[ "${DIST_GUI_SHA}" == "${REH_GUI_SHA}" ]] || die "升级后二进制 SHA（${REH_GUI_SHA}）与全新发布包（${DIST_GUI_SHA}）不一致，拒绝发布！"

  DIST_CLI_SHA="$(shasum -a 256 dist/澄净.app/Contents/Resources/fxclear | awk '{print $1}')"
  REH_CLI_SHA="$(shasum -a 256 "${REH_APP}/Contents/Resources/fxclear" | awk '{print $1}')"
  [[ "${DIST_CLI_SHA}" == "${REH_CLI_SHA}" ]] || die "升级后 App 内 CLI 与发布包不一致，拒绝发布！"
  ok "老客户端升级后二进制 SHA 与全新安装 100% 一致（${DIST_GUI_SHA}）"
fi

# ---------------------------------------------------------------------------
# 步骤 6：封装官方 zip 安装包
# ---------------------------------------------------------------------------
if [[ "${PUBLISH_ONLY}" == "0" ]]; then
  log "6/8 封装完整 App zip 与 CLI zip"
  rm -f "${APP_ZIP}" "${CLI_ZIP}"
  (cd dist && ditto -c -k --sequesterRsrc --keepParent 澄净.app "../${APP_ZIP}")
  (cd dist && zip -q "../${CLI_ZIP}" fxclear)
fi
[[ -f "${APP_ZIP}" && -f "${CLI_ZIP}" ]] || die "发布 zip 资产缺失"

ls -lh "${APP_ZIP}" "${CLI_ZIP}" "${DELTA_OUT}"

# dry-run 到此为止（完整验证了构建、增量包、打补丁字节一致性）
if [[ "${DRY_RUN}" == "1" ]]; then
  log "预演完成！已生成（本地测试用，未推送）："
  echo "  - ${APP_ZIP}"
  echo "  - ${CLI_ZIP}"
  echo "  - ${DELTA_OUT}"
  exit 0
fi

# ---------------------------------------------------------------------------
# Git 推送：HTTPS（直连/代理）优先，失败自动回退临时 SSH key 走 ssh.github.com:443
# ---------------------------------------------------------------------------
git_push_with_fallback() {
  local refspecs=("$@")
  log "推送 git 引用到 origin…"
  if git -c http.lowSpeedLimit=1024 -c http.lowSpeedTime=20 push origin "${refspecs[@]}" 2>/dev/null; then
    ok "HTTPS 直连推送成功"
    return 0
  fi
  if [[ -n "${FXC_PROXY_URL}" ]]; then
    warn "直连推送失败，尝试通过代理 ${FXC_PROXY_URL} 推送…"
    if git -c http.proxy="${FXC_PROXY_URL}" -c https.proxy="${FXC_PROXY_URL}" push origin "${refspecs[@]}"; then
      ok "代理推送成功"
      return 0
    fi
  fi

  warn "HTTPS 推送不通，启用备用通道：临时 deploy key 经 ssh.github.com:443 推送（完成后自动销毁密钥）"
  TMP_SSH_KEY="/tmp/.fxc-deploy-key-$$"
  rm -f "${TMP_SSH_KEY}" "${TMP_SSH_KEY}.pub"
  ssh-keygen -q -t ed25519 -N "" -f "${TMP_SSH_KEY}"
  local key_json key_id
  key_json="$(gh api "repos/${OWNER_REPO}/keys" -f title="fxc-auto-release-$$" -f key="$(cat "${TMP_SSH_KEY}.pub")" -F read_only=false)" || die "创建临时 deploy key 失败（请确认 gh 账号有仓库管理权限）"
  key_id="$(echo "${key_json}" | python3 -c "import sys,json; print(json.load(sys.stdin)['id'])")"
  echo "${key_id}" > /tmp/.fxc-deploy-key-id
  TMP_SSH_KEY_ID="${key_id}"

  local push_ok=0
  if GIT_SSH_COMMAND="ssh -i ${TMP_SSH_KEY} -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o ConnectTimeout=15" \
      git push "ssh://git@ssh.github.com:443/${OWNER_REPO}.git" "${refspecs[@]}"; then
    push_ok=1
  fi

  gh api -X DELETE "repos/${OWNER_REPO}/keys/${key_id}" >/dev/null 2>&1 || warn "请手动检查并删除仓库临时 deploy key（ID=${key_id}）"
  rm -f "${TMP_SSH_KEY}" "${TMP_SSH_KEY}.pub" /tmp/.fxc-deploy-key-id
  TMP_SSH_KEY=""

  [[ "${push_ok}" == "1" ]] || die "SSH 备用通道推送也失败，请检查网络连接"
  git fetch origin main --depth 1 2>/dev/null || true
  ok "已通过 ssh.github.com:443 成功推送，临时 deploy key 已销毁"
}

# ---------------------------------------------------------------------------
# 步骤 7：安装本机正式版（可选）+ Git 提交打标签推送
# ---------------------------------------------------------------------------
if [[ "${NO_INSTALL}" == "0" ]]; then
  log "7/8 安装 v${NEW_VER} 到 /Applications/澄净.app 与 ~/.local/bin/fxclear"
  # 先关闭正在运行的旧版正式 App（避免覆盖运行中文件），再原子替换目录
  pkill -f "/Applications/澄净.app/Contents/MacOS/fxClear" 2>/dev/null || true
  sleep 0.5
  rm -rf /Applications/澄净.app
  cp -R dist/澄净.app /Applications/澄净.app
  codesign --verify --deep --strict /Applications/澄净.app || die "安装到 /Applications 后签名校验失败"

  mkdir -p "${HOME}/.local/bin"
  cp dist/fxclear "${HOME}/.local/bin/.fxclear.new.$$"
  chmod +x "${HOME}/.local/bin/.fxclear.new.$$"
  mv -f "${HOME}/.local/bin/.fxclear.new.$$" "${HOME}/.local/bin/fxclear"
  ok "本机正式版已安装：$(plutil -extract CFBundleShortVersionString raw /Applications/澄净.app/Contents/Info.plist) / $(${HOME}/.local/bin/fxclear --version)"
  # 自动拉起新版本正式版 App 给用户立即使用
  open -a "/Applications/澄净.app" || true
else
  log "7/8 按参数跳过本机安装（--no-install）"
fi

log "提交 Git commit 与标签 ${TAG_NAME}"
git add -A -- Cargo.toml Cargo.lock README.md AGENTS.md crates/ Scripts/ release/NOTES-*.md .gitignore 2>/dev/null || git add Cargo.toml Cargo.lock crates/ Scripts/
if ! git diff --cached --quiet; then
  git commit -m "chore(release): ${TAG_NAME} ${TITLE}" || git commit --no-gpg-sign -m "chore(release): ${TAG_NAME} ${TITLE}"
fi

if ! git rev-parse "${TAG_NAME}" >/dev/null 2>&1; then
  git tag -a "${TAG_NAME}" -m "${TITLE}"
fi

git_push_with_fallback "refs/heads/main:refs/heads/main" "refs/tags/${TAG_NAME}:refs/tags/${TAG_NAME}"

# ---------------------------------------------------------------------------
# 步骤 8：创建 GitHub Release 并上传三个资产（支持 --clobber 断点续传）
# ---------------------------------------------------------------------------
log "8/8 创建/更新 GitHub Release ${TAG_NAME} 并上传三个资产"
NOTES_PATH="release/NOTES-${TAG_NAME}.md"
if gh release view "${TAG_NAME}" --repo "${OWNER_REPO}" >/dev/null 2>&1; then
  warn "Release ${TAG_NAME} 已存在，将覆盖更新其资产附件（断点续传模式）"
  gh release edit "${TAG_NAME}" --repo "${OWNER_REPO}" --title "${TITLE}" --notes-file "${NOTES_PATH}" --latest >/dev/null 2>&1 || true
  gh release upload "${TAG_NAME}" --repo "${OWNER_REPO}" --clobber "${APP_ZIP}" "${CLI_ZIP}" "${DELTA_OUT}"
else
  gh release create "${TAG_NAME}" --repo "${OWNER_REPO}" \
    --title "${TITLE}" --notes-file "${NOTES_PATH}" --latest \
    "${APP_ZIP}" "${CLI_ZIP}" "${DELTA_OUT}"
fi

# 线上终验：核对 latest 指针、三个资产上传状态
python3 - "${OWNER_REPO}" "${TAG_NAME}" "${FROM_VER}" <<'PY'
import json, subprocess, sys
repo, tag, from_ver = sys.argv[1], sys.argv[2], sys.argv[3]
latest = json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/releases/latest"]).decode())
assert latest["tag_name"] == tag, f"线上 latest 为 {latest['tag_name']}，预期 {tag}"
rel = json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/releases/tags/{tag}"]).decode())
assert not rel["draft"] and not rel["prerelease"], "Release 不应为草稿或预发布"
assets = {a["name"]: a for a in rel["assets"]}
required = [
    f"chengjing-macos-arm64-{tag}.zip",
    f"fxclear-cli-macos-arm64-{tag}.zip",
    f"chengjing-{from_ver}-to-{tag.lstrip('v')}.cxdelta",
]
for name in required:
    assert name in assets, f"Release 缺少资产 {name}"
    assert assets[name]["state"] == "uploaded", f"资产 {name} 未处于 uploaded 状态"
print(f"  ✓ 线上 Release {tag} 校验通过（Latest，非草稿，三个资产均 uploaded）")
PY

RELEASE_URL="https://github.com/${OWNER_REPO}/releases/tag/${TAG_NAME}"
printf '\n\033[32m============================================================\033[0m\n'
printf '\033[32m  发布成功：%s\033[0m\n' "${TAG_NAME}"
printf '  Release: %s\n' "${RELEASE_URL}"
printf '  增量包:  %s\n' "${DELTA_OUT}"
printf '\033[32m============================================================\033[0m\n'
