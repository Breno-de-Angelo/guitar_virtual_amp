#!/usr/bin/env sh
# Installs the lead/rhythm guitar separator, the transcription's second
# separation stage: it splits the guitar stem into the lead (solos, fills,
# melodies) and the rhythm guitar, so a solo played over a rhythm guitar in
# the same spot of the mix becomes its own track.
#   <data dir>/guitar_virtual_amp/tools/models/lead_rhythm/  checkpoint (~340 MB)
# (Linux: ~/.local/share/..., macOS: ~/Library/Application Support/...).
#
# - Model: a Mel-Band RoFormer trained on lead vs rhythm guitar by
#   "listra92", from the Hugging Face collection
#   noblebarkrr/mvsepless_resources (pinned commit). ITS LICENSE IS UNKNOWN:
#   the collection states none. It is downloaded for local, personal use
#   only; never bundle or redistribute it with the app.
# - It runs in the BS-RoFormer environment (msst-venv, MSST code and
#   separate_msst.py): run scripts/install_bs_roformer.sh first.
#
# On the GPU it needs about 2 GB of free memory; a 5-minute guitar stem
# takes ~20 s there.
set -eu
case "$(uname -s)" in
  Darwin) DATA="$HOME/Library/Application Support" ;;
  *) DATA="${XDG_DATA_HOME:-$HOME/.local/share}" ;;
esac
TOOLS="$DATA/guitar_virtual_amp/tools"
VENV="$TOOLS/msst-venv"
MODEL_DIR="$TOOLS/models/lead_rhythm"
REPO="https://huggingface.co/noblebarkrr/mvsepless_resources/resolve/e3963f330c985f30007b896922c11264eb7667e1/mel_band_roformer"
if [ ! -x "$VENV/bin/python" ] || [ ! -f "$VENV/separate_msst.py" ]; then
  echo "BS-RoFormer environment not found in $VENV: run scripts/install_bs_roformer.sh first" >&2
  exit 1
fi
echo "Lead/rhythm guitar model: its license is unknown (the collection states none)."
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
fetch "$REPO/mbr_lead_rhythm_guitar_listra92_config.yaml" \
  "$MODEL_DIR/mbr_lead_rhythm_guitar_listra92_config.yaml" \
  a26685bc9ab10aab4dc153b74ec3559f1b4bd2251d129a13b6b22fe3a27d382d
fetch "$REPO/mbr_lead_rhythm_guitar_listra92.ckpt" \
  "$MODEL_DIR/mbr_lead_rhythm_guitar_listra92.ckpt" \
  b3c47bca33609ca1ba0bb2d2076410bfd1eb941b051b72afc1f3e24d12b17eef
cat > "$MODEL_DIR/LICENSE_UNKNOWN.txt" <<EOF
Lead/rhythm guitar Mel-Band RoFormer (listra92), from $REPO
No license is stated for these weights. Downloaded for local, personal use
only by scripts/install_lead_rhythm.sh; don't redistribute them.
EOF
"$VENV/bin/python" -c "
import sys
sys.path.insert(0, '$VENV/src/msst')
from utils.settings import get_model_from_config
get_model_from_config('mel_band_roformer', '$MODEL_DIR/mbr_lead_rhythm_guitar_listra92_config.yaml')
"
echo "Lead/rhythm guitar model installed in $MODEL_DIR"
