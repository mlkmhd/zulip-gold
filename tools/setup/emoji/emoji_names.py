import json
from pathlib import Path
from typing import Any

# Shared with the native server. Regenerate with `generate_emoji_names`.
_catalog = Path(__file__).resolve().parents[3] / "rust-backend" / "data" / "emoji_names.json"
EMOJI_NAME_MAPS: dict[str, dict[str, Any]] = json.loads(_catalog.read_bytes())
