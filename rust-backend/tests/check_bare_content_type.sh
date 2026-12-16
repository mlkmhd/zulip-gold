#!/usr/bin/env bash
# Run from the repository root. Keep the recording and reports for review.
set -euo pipefail

work=$(mktemp -d)
echo "Temporary rust-anything workspace: $work"
unit=zerver/lib/mime_types.py
reference=$work/reference
bridge=$work/mime-rs
inputs=$PWD/rust-backend/tests/bare_content_type_inputs.jsonl

# The repository-wide plan groups this stdlib-only file with Django.
mkdir -p "$reference/zerver/lib"
cp "$unit" "$reference/$unit"
rust-anything bridge "$reference" "$unit" --out "$bridge" --end-state scaffold
rust-anything record "$bridge" --messages --count 1000 --inputs "$inputs"

# A Cargo path dependency pulls in a Lua include outside the backend crate.
# Assemble the unmodified module and its two helpers inside the checked port.
{
    echo '#![forbid(unsafe_code)]'
    echo 'mod draft_text {'
    sed -n '/^pub(crate) fn is_python_whitespace(/,/^}/p' rust-backend/src/draft_text.rs
    echo '}'
    echo 'mod widget_text {'
    sed -n '/^pub(crate) fn py_lines(/,/^}/p' rust-backend/src/widget_text.rs
    echo '}'
    echo 'mod mime_types {'
    cat rust-backend/src/mime_types.rs
    echo '}'
    cat <<'RUST'
use mime_types::HeaderError;

pub fn bare_content_type(content_type: String) -> Result<String, String> {
    mime_types::bare_content_type(&content_type).map_err(|error| match error {
        HeaderError::MultipleLines => {
            "ValueError: Header values may not contain linefeed or carriage return characters"
                .to_owned()
        }
        HeaderError::RequiresEmailParser => "Unsupported: requires Python email parser".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::bare_content_type;

    #[test]
    fn content_type() {
        assert_eq!(
            bare_content_type("IMAGE/JPEG; name=sample".into()).as_deref(),
            Ok("image/jpeg")
        );
        assert!(bare_content_type("x/y\nz".into()).is_err());
    }
}
RUST
} > "$bridge/src/port.rs"

cargo fmt --manifest-path "$bridge/Cargo.toml"
rust-anything build "$bridge"
rust-anything diff "$bridge"
rust-anything bench "$bridge" --explain
rust-anything gate "$bridge"
cmp "$unit" "$reference/$unit"
rust-anything contract "$bridge"
