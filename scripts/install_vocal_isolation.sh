#!/usr/bin/env sh
# Optional all-vocals SW + Leap Xe waveform average. Install BS-RoFormer SW
# first; this adds only the pinned Xe config and weights, not code or a venv.
# Unknown checkpoint license: local, personal use only. Never bundle or redistribute.
set -eu
case "$(uname -s)" in
  Darwin) DATA="$HOME/Library/Application Support" ;;
  *) DATA="${XDG_DATA_HOME:-$HOME/.local/share}" ;;
esac
TOOLS="$DATA/guitar_virtual_amp/tools"
VENV="$TOOLS/msst-venv"
DIR="$TOOLS/models/vocal_isolation"
REV=e3963f330c985f30007b896922c11264eb7667e1
REPO="https://huggingface.co/noblebarkrr/mvsepless_resources/resolve/$REV/bs_roformer"
MODEL=bs_leap_xe_voc_unwa
if [ ! -x "$VENV/bin/python" ] || [ ! -f "$VENV/separate_msst.py" ] ||
   [ ! -f "$VENV/src/msst/utils/model_utils.py" ]; then
  printf 'MSST environment not found in %s: run scripts/install_bs_roformer.sh first.\n' "$VENV" >&2
  exit 1
fi
printf '%s\n' 'Leap Xe: license unknown. Local, personal use only. Do not redistribute.'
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
  # Publish only verified, complete files; never replace an installed asset.
  ln "$STAGE/$1" "$dest"
}
fetch "${MODEL}_config.yaml" d3cb8c84be2e9bcbc64c1086e2256dc097ab5addebc5ce507818e90ff8cbdc25
fetch "$MODEL.ckpt" b739c1d2d87a81cd3dd3844ed9ad0bd678708c7a0a761a03a1aaff9af79a096d
if [ ! -e "$DIR/LICENSE_UNKNOWN.txt" ]; then
  printf 'Leap Xe: %s/%s.ckpt\nLicense unknown. Local, personal use only; do not redistribute.\n' \
    "$REPO" "$MODEL" > "$STAGE/LICENSE_UNKNOWN.txt"
  ln "$STAGE/LICENSE_UNKNOWN.txt" "$DIR/LICENSE_UNKNOWN.txt"
fi
printf 'All-vocal model installed in %s. GVA_VOCAL_ISOLATION=sw disables the extra pass.\n' "$DIR"
