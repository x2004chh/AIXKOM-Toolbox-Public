use crate::{Failure, Issue, net};
use url::Url;

pub(crate) const MAX_DEPTH: usize = 3;

pub(crate) enum Playlist {
    Master(Vec<Variant>),
    LiveMedia(Vec<Url>),
    Ended(Vec<Url>),
}

pub(crate) struct Variant {
    pub(crate) url: Url,
    pub(crate) height: Option<u32>,
    bandwidth: u64,
}

pub(crate) fn select(mut variants: Vec<Variant>, ceiling: Option<u32>) -> Variant {
    variants.sort_by_key(|variant| (variant.height, variant.bandwidth));
    let index = match ceiling {
        Some(ceiling) => variants
            .iter()
            .rposition(|variant| variant.height.is_some_and(|height| height <= ceiling))
            .or_else(|| variants.iter().position(|variant| variant.height.is_some())),
        None => None,
    }
    .unwrap_or(variants.len() - 1);
    variants.swap_remove(index)
}

pub(crate) fn parse(text: &str, base: &Url, access: net::Access) -> Result<Playlist, Failure> {
    let mut lines = text.lines();
    if lines.next() != Some("#EXTM3U") {
        return Err(Issue::InvalidPlaylist.into());
    }
    let mut variants = Vec::new();
    let mut target_duration = false;
    let mut pending_segment = false;
    let mut segments = Vec::new();
    let mut ended = false;

    while let Some(line) = lines.next() {
        if let Some(attributes) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let path = lines
                .next()
                .filter(|path| !path.is_empty() && !path.starts_with('#'))
                .ok_or(Issue::InvalidPlaylist)?;
            variants.push(variant(attributes, net::follow(base, path, access)?)?);
        } else if let Some(duration) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            if target_duration || !duration.parse::<u64>().is_ok_and(|duration| duration > 0) {
                return Err(Issue::InvalidPlaylist.into());
            }
            target_duration = true;
        } else if let Some(info) = line.strip_prefix("#EXTINF:") {
            let duration = info.split_once(',').ok_or(Issue::InvalidPlaylist)?.0;
            if pending_segment
                || ended
                || !duration
                    .parse::<f64>()
                    .is_ok_and(|duration| duration.is_finite() && duration > 0.0)
            {
                return Err(Issue::InvalidPlaylist.into());
            }
            pending_segment = true;
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
        } else if !line.is_empty() && !line.starts_with('#') {
            if !pending_segment || ended {
                return Err(Issue::InvalidPlaylist.into());
            }
            segments.push(net::follow(base, line, access)?);
            pending_segment = false;
        } else {
            validate_tag(line, base, access)?;
        }
    }

    if pending_segment
        || (!variants.is_empty() && (target_duration || !segments.is_empty() || ended))
    {
        return Err(Issue::InvalidPlaylist.into());
    }
    if !variants.is_empty() {
        return Ok(Playlist::Master(variants));
    }
    if !target_duration {
        return Err(Issue::InvalidPlaylist.into());
    }
    if ended {
        return Ok(Playlist::Ended(segments));
    }
    Ok(Playlist::LiveMedia(segments))
}

fn validate_tag(line: &str, base: &Url, access: net::Access) -> Result<(), Failure> {
    let Some((tag, attributes)) = line.split_once(':') else {
        return Ok(());
    };
    match tag {
        "#EXT-X-DEFINE" | "#EXT-X-CONTENT-STEERING" => return Err(Issue::InvalidPlaylist.into()),
        "#EXT-X-MEDIA"
        | "#EXT-X-I-FRAME-STREAM-INF"
        | "#EXT-X-KEY"
        | "#EXT-X-SESSION-KEY"
        | "#EXT-X-MAP"
        | "#EXT-X-PART"
        | "#EXT-X-PRELOAD-HINT"
        | "#EXT-X-RENDITION-REPORT"
        | "#EXT-X-SESSION-DATA" => {}
        _ => return Ok(()),
    }
    for (name, value) in attribute_pairs(attributes)? {
        if name == "URI" {
            net::follow(base, unquote(value)?, access)?;
            // A leaf URL cannot carry a master playlist's separate audio/subtitle track.
            if tag == "#EXT-X-MEDIA" {
                return Err(Issue::InvalidPlaylist.into());
            }
        }
    }
    Ok(())
}

fn variant(attributes: &str, url: Url) -> Result<Variant, Failure> {
    let mut bandwidth = None;
    let mut height = None;
    for (name, value) in attribute_pairs(attributes)? {
        match name {
            "BANDWIDTH" if bandwidth.is_none() => {
                bandwidth = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|&value| value > 0)
                        .ok_or(Issue::InvalidPlaylist)?,
                );
            }
            "RESOLUTION" if height.is_none() => {
                let (width, lines) = value.split_once('x').ok_or(Issue::InvalidPlaylist)?;
                if !width.parse::<u32>().is_ok_and(|width| width > 0) {
                    return Err(Issue::InvalidPlaylist.into());
                }
                height = Some(
                    lines
                        .parse::<u32>()
                        .ok()
                        .filter(|&value| value > 0)
                        .ok_or(Issue::InvalidPlaylist)?,
                );
            }
            "AUDIO" | "SUBTITLES" | "VIDEO" | "BANDWIDTH" | "RESOLUTION" => {
                return Err(Issue::InvalidPlaylist.into());
            }
            _ => {}
        }
    }
    Ok(Variant {
        url,
        height,
        bandwidth: bandwidth.ok_or(Issue::InvalidPlaylist)?,
    })
}

fn unquote(value: &str) -> Result<&str, Failure> {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .ok_or(Issue::InvalidPlaylist.into())
}

fn attribute_pairs(mut input: &str) -> Result<Vec<(&str, &str)>, Failure> {
    let mut pairs = Vec::new();
    while !input.is_empty() {
        let (name, rest) = input.split_once('=').ok_or(Issue::InvalidPlaylist)?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(Issue::InvalidPlaylist.into());
        }
        let end = if let Some(quoted) = rest.strip_prefix('"') {
            quoted.find('"').ok_or(Issue::InvalidPlaylist)? + 2
        } else {
            rest.find(',').unwrap_or(rest.len())
        };
        let (value, tail) = rest.split_at(end);
        if value.is_empty() || (value.contains('"') && !value.starts_with('"')) {
            return Err(Issue::InvalidPlaylist.into());
        }
        pairs.push((name, value));
        if tail.is_empty() {
            break;
        }
        input = tail
            .strip_prefix(',')
            .filter(|tail| !tail.is_empty())
            .ok_or(Issue::InvalidPlaylist)?;
    }
    Ok(pairs)
}
