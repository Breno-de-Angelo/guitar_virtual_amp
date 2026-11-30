#!/usr/bin/env sh
# Optional Becruily karaoke BS-RoFormer. Assets only: reuse the SW install's
# Python, separate_msst.py and pinned MSST. Unknown license; do not redistribute.
set -eu
case "$(uname -s)" in
  Darwin) DATA="$HOME/Library/Application Support" ;;
  *) DATA="${XDG_DATA_HOME:-$HOME/.local/share}" ;;
esac
TOOLS="$DATA/guitar_virtual_amp/tools"
VENV="$TOOLS/msst-venv"
DIR="$TOOLS/models/becruily_karaoke"
MSST_REV=1523206d12a521bdb20673726562524cf0f9635b
REV=e3963f330c985f30007b896922c11264eb7667e1
REPO="https://huggingface.co/noblebarkrr/mvsepless_resources/resolve/$REV/bs_roformer"
MODEL=bs_karaoke_becruily
if [ ! -x "$VENV/bin/python" ] || [ ! -f "$VENV/separate_msst.py" ] ||
   [ ! -f "$VENV/src/msst/utils/model_utils.py" ] ||
   [ "$(git -C "$VENV/src/msst" rev-parse HEAD 2>/dev/null)" != "$MSST_REV" ]; then
  printf 'Pinned MSST environment not found in %s: run scripts/install_bs_roformer.sh first.\n' "$VENV" >&2
  exit 1
fi
printf '%s\n' 'Becruily: license unknown. Local, personal use only. Do not redistribute.'
mkdir -p "$DIR"
STAGE=$(mktemp -d "$DIR/.install.XXXXXXXX")
trap 'rm -rf "$STAGE"' 0
trap 'exit 1' HUP INT TERM

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum < "$1"
  else shasum -a 256 < "$1"; fi
}
fetch() {
  dest="$DIR/$1"
  if [ -e "$dest" ] || [ -L "$dest" ]; then
    if [ -f "$dest" ]; then
      digest=$(sha256 "$dest")
      [ "${digest%% *}" = "$2" ] && return 0
    fi
    printf 'Not the pinned file; refusing to overwrite %s\n' "$dest" >&2
    exit 1
  fi
  curl -fL --retry 3 -o "$STAGE/$1" "$REPO/$1"
  digest=$(sha256 "$STAGE/$1")
  if [ "${digest%% *}" != "$2" ]; then
    printf 'Checksum mismatch for %s; not installed\n' "$1" >&2
    exit 1
  fi
  ln "$STAGE/$1" "$dest"
}
fetch "${MODEL}_config.yaml" 31700d59a6d92eccb5e805d70b2cfb2514835ed2ae95c6f4902c24f60cabb28e
fetch "$MODEL.ckpt" eb90ee24c1154d83fbcfd27e96182f19e061557cc6e4746953125e08c29389f9
if [ ! -e "$DIR/LICENSE_UNKNOWN.txt" ]; then
  printf 'Becruily: %s/%s.ckpt\nLicense unknown. Local, personal use only; do not redistribute.\n' \
    "$REPO" "$MODEL" > "$STAGE/LICENSE_UNKNOWN.txt"
  ln "$STAGE/LICENSE_UNKNOWN.txt" "$DIR/LICENSE_UNKNOWN.txt"
fi
printf 'Becruily installed in %s. GVA_BACKING_VOCALS=aufr33 selects the legacy cascade.\n' "$DIR"
