//! EXT-X-DEFINE values are local to one playlist read. Only explicit
//! IMPORT declarations can see a parent and no values go into resume data.
use super::{attr_value, BoxError};
use percent_encoding::percent_decode_str;
use std::{borrow::Cow, collections::HashMap};
use url::Url;

pub(crate) type Definitions = HashMap<String, String>;

const INVALID: &str = "Invalid or missing HLS playlist variable.";
const LARGE: &str = "Expanded HLS playlist is too large.";

pub(super) fn imports(text: &str) -> bool {
    text.lines().any(|line| line.trim().strip_prefix("#EXT-X-DEFINE:").is_some_and(|s| attr_value(s, "IMPORT").is_some()))
}

fn substitute(s: &str, defs: &Definitions) -> Result<String, BoxError> {
    let mut remaining = s;
    let mut result = String::new();
    while let Some((prefix, tail)) = remaining.split_once("{$") {
        let (name, after) = tail.split_once('}').ok_or(INVALID)?;
        let value = defs.get(name).ok_or(INVALID)?;
        if result.len() + prefix.len() + value.len() > 16384 {
            return Err(LARGE.into());
        }
        result.push_str(prefix);
        result.push_str(value);
        remaining = after;
    }
    result.push_str(remaining);
    if result.contains("{$") || result.len() > 16384 {
        return Err(INVALID.into());
    }
    Ok(result)
}

fn define(attrs: &str, base: &Url, parent: &Definitions, local: &mut Definitions) -> Result<(), BoxError> {
    let read = |k| attr_value(attrs, k);
    let (name, value) = match (read("NAME"), read("VALUE"), read("IMPORT"), read("QUERYPARAM")) {
        (Some(name), Some(value), None, None) => (name, substitute(&value, local)?),
        (None, None, Some(name), None) => {
            let value = parent.get(&name).ok_or("Missing parent definition in this HLS playlist.")?;
            (name, value.clone())
        }
        (None, None, None, Some(name)) => {
            // URL form decoders turn '+' into a space. Signed URLs require
            // percent decoding only, from the final address after redirects.
            let value = base
                .query()
                .unwrap_or("")
                .split('&')
                .filter_map(|p| p.split_once('='))
                .find(|(k, _)| percent_decode_str(k).decode_utf8().is_ok_and(|s| s == name))
                .map(|(_, v)| v)
                .ok_or(INVALID)?;
            (name, percent_decode_str(value).decode_utf8().map_err(|_| INVALID)?.into_owned())
        }
        _ => return Err(INVALID.into()),
    };
    if name.is_empty()
        || name.len() > 256
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || value.len() > 8192
        || value.contains('"')
        || value.chars().any(char::is_control)
        || local.len() >= 128
        || local.contains_key(&name)
    {
        return Err(INVALID.into());
    }
    local.insert(name, value);
    Ok(())
}

pub(crate) fn expand<'a>(text: &'a str, base: &Url, parent: &Definitions) -> Result<(Cow<'a, str>, Definitions), BoxError> {
    let mut defs = Definitions::new();
    if !text.contains("#EXT-X-DEFINE:") && !text.contains("{$") {
        return Ok((Cow::Borrowed(text), defs));
    }
    let mut output = String::new();
    for line in text.lines().map(str::trim) {
        if let Some(attrs) = line.strip_prefix("#EXT-X-DEFINE:") {
            define(attrs, base, parent, &mut defs)?;
            continue;
        }
        if line.contains("{$") && (!line.starts_with('#') || line.starts_with("#EXT-X-")) {
            output.push_str(&substitute(line, &defs)?);
        } else {
            output.push_str(line);
        }
        output.push('\n');
        if output.len() > 16 * 1024 * 1024 {
            return Err(LARGE.into());
        }
    }
    Ok((Cow::Owned(output), defs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_scoped_values_and_preserves_query_encoding() {
        let base = Url::parse("https://media.example/redirect?sig=one%252Btwo+three%2Ffour").unwrap();
        let master = "#EXTM3U\n#EXT-X-DEFINE:NAME=\"folder\",VALUE=\"video\"\n#EXT-X-DEFINE:QUERYPARAM=\"sig\"\n\
                      #EXT-X-MEDIA:TYPE=AUDIO,URI=\"{$folder}/audio.m3u8?x={$sig}\"\n{$folder}/720.m3u8\n";
        let (expanded, parent) = expand(master, &base, &Definitions::new()).unwrap();
        assert!(expanded.contains("video/audio.m3u8?x=one%2Btwo+three/four"));
        assert!(expanded.contains("video/720.m3u8"));
        let child = "#EXTM3U\n#EXT-X-DEFINE:IMPORT=\"folder\"\n#EXT-X-MAP:URI=\"{$folder}/init\"\n{$folder}/part\n";
        let (expanded, local) = expand(child, &base, &parent).unwrap();
        assert!(expanded.contains("URI=\"video/init\""));
        assert!(expanded.ends_with("video/part\n"));
        assert_eq!(local.len(), 1);
        assert!(expand("{$sig}/part", &base, &parent).is_err());
        assert!(expand(child, &base, &Definitions::new()).is_err());
    }

    #[test]
    fn no_unresolved_or_dangerous_values() {
        let base = Url::parse("https://media.example/?v=%0Atext").unwrap();
        for case in [
            "#EXT-X-DEFINE:NAME=\"a\",VALUE=\"b\"\n#EXT-X-DEFINE:NAME=\"a\",VALUE=\"x\"",
            "#EXT-X-DEFINE:QUERYPARAM=\"v\"",
            "#EXT-X-DEFINE:QUERYPARAM=\"absent\"",
            "{$later}\n#EXT-X-DEFINE:NAME=\"later\",VALUE=\"a\"",
            "#EXT-X-DEFINE:NAME=\"a\",VALUE=\"{$a}\"",
        ] {
            assert!(expand(case, &base, &Definitions::new()).is_err());
        }
    }
}
