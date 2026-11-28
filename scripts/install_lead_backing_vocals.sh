#!/usr/bin/env sh
# Installs the lead/backing vocals separator, used when a transcription
# splits doubled parts ("Split doubled parts" in the Transcribe form,
# --split-parts in the CLI): it splits the vocal stem into the lead vocal
# (Voz 1) and the backing vocals (Voz 2).
#   <data dir>/guitar_virtual_amp/tools/models/lead_backing_vocals/  checkpoint (~910 MB)
# (Linux: ~/.local/share/..., macOS: ~/Library/Application Support/...).
#
# - Model: aufr33 & viperx's karaoke Mel-Band RoFormer, from the Hugging
#   Face collection noblebarkrr/mvsepless_resources (pinned commit). Its
#   target ("karaoke") is the lead vocal. ITS LICENSE IS UNKNOWN: the
#   collection states none. It is downloaded for local, personal use only;
#   never bundle or redistribute it with the app.
# - It runs in the BS-RoFormer environment (msst-venv, MSST code and
#   separate_msst.py): run scripts/install_bs_roformer.sh first.
#
# On the GPU it needs about 2.5 GB of free memory; a 5-minute vocal stem
# takes ~30 s there.
set -eu
case "$(uname -s)" in
  Darwin) DATA="$HOME/Library/Application Support" ;;
  *) DATA="${XDG_DATA_HOME:-$HOME/.local/share}" ;;
esac
TOOLS="$DATA/guitar_virtual_amp/tools"
VENV="$TOOLS/msst-venv"
MODEL_DIR="$TOOLS/models/lead_backing_vocals"
REPO="https://huggingface.co/noblebarkrr/mvsepless_resources/resolve/e3963f330c985f30007b896922c11264eb7667e1/mel_band_roformer"
if [ ! -x "$VENV/bin/python" ] || [ ! -f "$VENV/separate_msst.py" ]; then
  echo "BS-RoFormer environment not found in $VENV: run scripts/install_bs_roformer.sh first" >&2
  exit 1
fi
echo "Lead/backing vocals model: its license is unknown (the collection states none)."
echo "It is installed for local, personal use only. Don't redistribute it."
sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
# fetch URL DEST SHA256 (skipped when DEST already has that checksum)
fetch() {
  if [ -f "$2" ] && [ "$(sha256 "$2")" = "$3" ]; then
    echo "already downloaded: $2"
    return
  fi
  curl -fL --retry 3 -C - -o "$2.part" "$1"
  got="$(sha256 "$2.part")"
  if [ "$got" != "$3" ]; then
    rm -f "$2.part"
    echo "checksum mismatch for $1 (got $got)" >&2
    exit 1
  fi
  mv "$2.part" "$2"
}
mkdir -p "$MODEL_DIR"
fetch "$REPO/mbr_karaoke_aufr33_viperx_config.yaml" \
  "$MODEL_DIR/mbr_karaoke_aufr33_viperx_config.yaml" \
  65db92865146346f52a8fe0843b870bca3487f4ee332b5f6b8ef4da505c6132a
fetch "$REPO/mbr_karaoke_aufr33_viperx.ckpt" \
  "$MODEL_DIR/mbr_karaoke_aufr33_viperx.ckpt" \
  1de20d459332fe8869aeb01327a31df0032262706e1365114e852dc271779813
cat > "$MODEL_DIR/LICENSE_UNKNOWN.txt" <<EOF
Lead/backing vocals (karaoke) Mel-Band RoFormer (aufr33, viperx), from $REPO
No license is stated for these weights. Downloaded for local, personal use
only by scripts/install_lead_backing_vocals.sh; don't redistribute them.
EOF
"$VENV/bin/python" -c "
import sys
sys.path.insert(0, '$VENV/src/msst')
from utils.settings import get_model_from_config
get_model_from_config('mel_band_roformer', '$MODEL_DIR/mbr_karaoke_aufr33_viperx_config.yaml')
"
echo "Lead/backing vocals model installed in $MODEL_DIR"
