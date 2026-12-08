use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedChannel {
    pub channel_id: String,
    pub title: String,
    pub handle: Option<String>,
}

pub fn is_valid_uc_id(s: &str) -> bool {
    s.starts_with("UC")
        && s.len() >= 10
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Resolves a YouTube URL, `@handle`, or canonical `UC...` ID to `(channel_id, title)`.
/// Falls back cleanly on direct `UC...` IDs even when offline.
pub fn resolve_youtube_input(raw_input: &str) -> Result<ResolvedChannel, String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err("Enter a YouTube channel URL, @handle, or UC... channel ID".to_string());
    }

    if is_valid_uc_id(trimmed) {
        return Ok(ResolvedChannel {
            channel_id: trimmed.to_string(),
            title: trimmed.to_string(),
            handle: None,
        });
    }

    let url = normalize_youtube_input_to_url(trimmed)?;
    // Fast-path /channel/UC... if offline, but still try fetching title if online
    let url_uc = extract_uc_from_url(&url);

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(6))
        .build();
    match agent
        .get(&url)
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36",
        )
        .set("Accept-Language", "en-US,en;q=0.9")
        .call()
    {
        Ok(resp) => {
            let html = resp
                .into_string()
                .map_err(|e| format!("failed reading YouTube HTML: {e}"))?;
            parse_youtube_channel_from_html(&url, &html)
        }
        Err(e) => {
            if let Some(id) = url_uc {
                Ok(ResolvedChannel {
                    channel_id: id.clone(),
                    title: id,
                    handle: None,
                })
            } else {
                Err(format!("Could not resolve channel online ({e}). Enter the canonical UC... channel ID manually."))
            }
        }
    }
}

fn normalize_youtube_input_to_url(input: &str) -> Result<String, String> {
    if input.starts_with('@') {
        return Ok(format!("https://www.youtube.com/{input}"));
    }
    if input.starts_with("http://") || input.starts_with("https://") {
        return Ok(input.to_string());
    }
    if input.contains("youtube.com/") || input.contains("youtu.be/") {
        return Ok(format!("https://{input}"));
    }
    Err("Unrecognized input. Provide a YouTube URL, @handle, or canonical UC... ID.".to_string())
}

fn extract_uc_from_url(url: &str) -> Option<String> {
    let idx = url.find("/channel/UC")?;
    let rest = &url[idx + "/channel/".len()..];
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if is_valid_uc_id(&id) {
        Some(id)
    } else {
        None
    }
}

/// Pure HTML parser extracting canonical `UC...` channel ID and display title from
/// `/@handle`, `/channel/UC...`, or `/watch?v=...` YouTube HTML payloads.
pub fn parse_youtube_channel_from_html(url: &str, html: &str) -> Result<ResolvedChannel, String> {
    let handle = extract_handle_from_text(url).or_else(|| extract_handle_from_text(html));

    let channel_id = extract_uc_from_url(url)
        .or_else(|| extract_between(html, r#"rel="canonical" href="https://www.youtube.com/channel/"#, "\""))
        .or_else(|| extract_between(html, r#"itemprop="identifier" content=""#, "\""))
        .or_else(|| extract_between(html, r#""externalId":""#, "\""))
        .or_else(|| extract_between(html, r#""channelId":""#, "\""))
        .filter(|id| is_valid_uc_id(id))
        .ok_or_else(|| "Could not find canonical UC... channel ID in YouTube page HTML".to_string())?;

    let title = extract_between(html, r#""ownerChannelName":""#, "\"")
        .or_else(|| extract_between(html, r#""author":""#, "\""))
        .or_else(|| extract_between(html, r#"property="og:title" content=""#, "\""))
        .or_else(|| {
            extract_between(html, "<title>", "</title>")
                .map(|t| t.trim_end_matches(" - YouTube").trim().to_string())
        })
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| channel_id.clone());

    Ok(ResolvedChannel {
        channel_id,
        title: html_unescape(&title),
        handle,
    })
}

fn extract_between(haystack: &str, prefix: &str, suffix: &str) -> Option<String> {
    let start = haystack.find(prefix)? + prefix.len();
    let rest = &haystack[start..];
    let end = rest.find(suffix)?;
    Some(rest[..end].to_string())
}

fn extract_handle_from_text(text: &str) -> Option<String> {
    let idx = text.find("/@")?;
    let rest = &text[idx + 1..];
    let h: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '@' || *c == '_' || *c == '-' || *c == '.')
        .collect();
    if h.len() > 1 {
        Some(h.to_ascii_lowercase())
    } else {
        None
    }
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_canonical_channel_id_from_handle_page_html() {
        let html = r#"
          <html><head>
            <link rel="canonical" href="https://www.youtube.com/channel/UC2C_jShtL725hvbm1arSV9w">
            <meta property="og:title" content="CGP Grey">
          </head><body>{"externalId":"UC2C_jShtL725hvbm1arSV9w"}</body></html>
        "#;
        let res = parse_youtube_channel_from_html("https://www.youtube.com/@CGPGrey", html).unwrap();
        assert_eq!(res.channel_id, "UC2C_jShtL725hvbm1arSV9w");
        assert_eq!(res.title, "CGP Grey");
        assert_eq!(res.handle.as_deref(), Some("@cgpgrey"));
    }

    #[test]
    fn parses_canonical_channel_id_from_watch_page_html() {
        let html = r#"
          <html><head><title>Rust Video - YouTube</title></head>
          <body><script>var ytInitialPlayerResponse = {"videoDetails":{"videoId":"xyz","channelId":"UCaYhcQSRBN_yN2i4v-b5GDA","author":"Jon Gjengset"}};</script></body></html>
        "#;
        let res =
            parse_youtube_channel_from_html("https://www.youtube.com/watch?v=xyz", html).unwrap();
        assert_eq!(res.channel_id, "UCaYhcQSRBN_yN2i4v-b5GDA");
        assert_eq!(res.title, "Jon Gjengset");
    }

    #[test]
    fn parses_channel_url_directly() {
        let html = r#"<html><head><meta property="og:title" content="Example &amp; Co"></head></html>"#;
        let res = parse_youtube_channel_from_html(
            "https://www.youtube.com/channel/UCxxxxxxxxxxxxxxxxxxxxxx/videos",
            html,
        )
        .unwrap();
        assert_eq!(res.channel_id, "UCxxxxxxxxxxxxxxxxxxxxxx");
        assert_eq!(res.title, "Example & Co");
    }
}
