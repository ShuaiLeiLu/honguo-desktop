//! Ephemeral `hongguo-local://` media capability registry compatible with
//! `src/native/media-access.js`, backed by `hg_core::file_identity`.

use crate::online_play::{media_range, MediaHttpRequest, MediaHttpResponse, MediaRange};
use hg_core::file_identity::{read_file_identity, same_file_object, FileIdentity};
use rand::RngCore;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use url::Url;

fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

pub struct MediaAccessEntry {
    pub file: PathBuf,
    pub identity: Option<FileIdentity>,
    pub validate: Option<Box<dyn Fn(&Path) -> bool>>,
}

pub struct CorsRequest {
    pub origin: Option<String>,
    pub initiator_origin: Option<String>,
}

pub struct MediaAccess {
    dev_origin: String,
    files: HashMap<String, MediaAccessEntry>,
    ids: HashMap<PathBuf, String>,
}

impl MediaAccess {
    pub fn new(dev_url: Option<&str>) -> Self {
        let dev_origin = dev_url
            .and_then(|u| Url::parse(u).ok())
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        Self {
            dev_origin,
            files: HashMap::new(),
            ids: HashMap::new(),
        }
    }

    fn allowed(&self, origin: &str) -> bool {
        origin == "null"
            || origin == "file://"
            || (!self.dev_origin.is_empty() && origin == self.dev_origin)
    }

    fn register(
        &mut self,
        file: &Path,
        identity: Option<FileIdentity>,
        validate: Option<Box<dyn Fn(&Path) -> bool>>,
    ) -> String {
        let resolved = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        let resolved = if resolved.exists() {
            resolved
        } else {
            file.to_path_buf()
        };
        if let Some(id) = self.ids.get(&resolved).cloned() {
            if let Some(entry) = self.files.get_mut(&id) {
                if !same_file_object(entry.identity.as_ref(), identity.as_ref()) {
                    self.ids.remove(&resolved);
                    self.files.remove(&id);
                } else {
                    entry.identity = identity;
                    if validate.is_some() {
                        entry.validate = validate;
                    }
                    return format!("hongguo-local://f/{id}");
                }
            }
        }
        let id = random_uuid();
        self.ids.insert(resolved.clone(), id.clone());
        self.files.insert(
            id.clone(),
            MediaAccessEntry {
                file: resolved,
                identity,
                validate,
            },
        );
        format!("hongguo-local://f/{id}")
    }

    pub fn local_url(
        &mut self,
        file: &str,
        validate: Option<Box<dyn Fn(&Path) -> bool>>,
    ) -> String {
        let path = PathBuf::from(file);
        let identity = read_file_identity(&path, true).ok();
        self.register(&path, identity, validate)
    }

    pub fn local_url_with_identity(
        &mut self,
        file: &str,
        identity: &FileIdentity,
        validate: Option<Box<dyn Fn(&Path) -> bool>>,
    ) -> Result<String, String> {
        if identity
            .content_hash
            .as_deref()
            .map(|s| s.is_empty())
            .unwrap_or(true)
        {
            return Err("下载视频身份不完整".into());
        }
        Ok(self.register(Path::new(file), Some(identity.clone()), validate))
    }

    fn entry_id(value: &str) -> Option<String> {
        let url = Url::parse(value).ok()?;
        if url.host_str() != Some("f") || url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        let path = url.path().strip_prefix('/')?;
        if path.is_empty() {
            None
        } else {
            Some(path.to_string())
        }
    }

    pub fn resolve_local(&self, value: &str) -> Option<String> {
        let id = Self::entry_id(value)?;
        self.files
            .get(&id)
            .map(|e| e.file.to_string_lossy().to_string())
    }

    pub fn is_valid(&mut self, value: &str) -> bool {
        let Some(id) = Self::entry_id(value) else {
            return false;
        };
        let Some(entry) = self.files.get(&id) else {
            return false;
        };
        let Some(identity) = entry.identity.clone() else {
            return false;
        };
        let current = read_file_identity(&entry.file, true).ok();
        if !same_file_object(Some(&identity), current.as_ref()) {
            let path = entry.file.clone();
            self.files.remove(&id);
            if self
                .ids
                .get(&path)
                .map(|existing| existing == &id)
                .unwrap_or(false)
            {
                self.ids.remove(&path);
            }
            return false;
        }
        match &entry.validate {
            Some(validate) => validate(&entry.file),
            None => false,
        }
    }

    pub fn cors_headers(&self, request: &CorsRequest) -> Option<Vec<(String, String)>> {
        if let Some(origin) = request.origin.as_deref() {
            if !self.allowed(origin) {
                return None;
            }
        }
        if let Some(initiator) = request.initiator_origin.as_deref() {
            if !self.allowed(initiator) {
                return None;
            }
        }
        if let (Some(origin), Some(initiator)) = (
            request.origin.as_deref(),
            request.initiator_origin.as_deref(),
        ) {
            if origin != initiator && !(origin == "null" && initiator == "file://") {
                return None;
            }
        }
        Some(vec![
            (
                "Access-Control-Allow-Origin".into(),
                request.origin.clone().unwrap_or_else(|| "null".into()),
            ),
            ("Vary".into(), "Origin".into()),
            ("Cache-Control".into(), "no-store".into()),
        ])
    }

    pub fn clear(&mut self) {
        self.files.clear();
        self.ids.clear();
    }
}

impl MediaAccess {
    fn attach_cors(response: &mut MediaHttpResponse, cors: Vec<(String, String)>) {
        for (k, v) in cors {
            if let Some((_, existing)) = response
                .headers
                .iter_mut()
                .find(|(name, _)| name.eq_ignore_ascii_case(&k))
            {
                *existing = v;
            } else {
                response.headers.push((k, v));
            }
        }
    }

    /// Handles a `hongguo-local://f/<capability>` request with same-origin CORS
    /// validation, identity checks, extension allowlist and single Range support.
    pub fn handle_local_request(&mut self, request: &MediaHttpRequest) -> MediaHttpResponse {
        let cors = self.cors_headers(&CorsRequest {
            origin: request.origin.clone(),
            initiator_origin: request.initiator_origin.clone(),
        });
        let Some(cors) = cors else {
            return MediaHttpResponse::text(403, "forbidden origin");
        };
        let mut response = self.handle_local_inner(request);
        Self::attach_cors(&mut response, cors);
        response
    }

    fn handle_local_inner(&mut self, request: &MediaHttpRequest) -> MediaHttpResponse {
        if !matches!(request.method.as_str(), "GET" | "HEAD") {
            return MediaHttpResponse {
                status: 405,
                headers: Vec::new(),
                body: None,
            };
        }
        let Some(file_path) = self.resolve_local(&request.url) else {
            return MediaHttpResponse::text(400, "bad path");
        };
        if !self.is_valid(&request.url) {
            return MediaHttpResponse::text(400, "bad path");
        }
        if !regex::Regex::new(r"(?i)\.(mp4|m4v|mov|webm)$")
            .unwrap()
            .is_match(&file_path)
        {
            return MediaHttpResponse::text(403, "forbidden");
        }
        let size = match std::fs::metadata(&file_path) {
            Ok(meta) => meta.len() as usize,
            Err(_) => return MediaHttpResponse::text(404, "not found"),
        };
        let range = media_range(request.header("range"), size);
        if range == MediaRange::Invalid {
            return MediaHttpResponse {
                status: 416,
                headers: vec![("Content-Range".into(), format!("bytes */{size}"))],
                body: None,
            };
        }
        let mut headers = vec![
            ("Content-Type".into(), "video/mp4".into()),
            ("Accept-Ranges".into(), "bytes".into()),
        ];
        let (start, end, partial) = match range {
            MediaRange::Some { start, end } => (start, end, true),
            _ => (0, size.saturating_sub(1), false),
        };
        if partial {
            headers.push((
                "Content-Range".into(),
                format!("bytes {start}-{end}/{size}"),
            ));
            headers.push(("Content-Length".into(), (end - start + 1).to_string()));
        } else {
            headers.push(("Content-Length".into(), size.to_string()));
        }
        if request.method == "HEAD" {
            return MediaHttpResponse {
                status: if partial { 206 } else { 200 },
                headers,
                body: None,
            };
        }
        let read_result = (|| -> Result<Vec<u8>, std::io::Error> {
            let mut file = std::fs::File::open(&file_path)?;
            if partial {
                file.seek(SeekFrom::Start(start as u64))?;
                let mut buf = vec![0u8; end - start + 1];
                file.read_exact(&mut buf)?;
                Ok(buf)
            } else {
                let mut buf = Vec::new();
                file.read_to_end(&mut buf)?;
                Ok(buf)
            }
        })();
        match read_result {
            Ok(body) => MediaHttpResponse {
                status: if partial { 206 } else { 200 },
                headers,
                body: Some(body),
            },
            Err(_) => MediaHttpResponse::text(500, "error"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn registers_random_capabilities_and_invalidates_on_file_change() {
        let dir = std::env::temp_dir().join(format!("hg-media-access-{}", random_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("video.mp4");
        let mut f = std::fs::File::create(&file).unwrap();
        f.write_all(b"0123456789").unwrap();
        drop(f);
        let mut access = MediaAccess::new(Some("http://localhost:5173"));
        let url = access.local_url(file.to_str().unwrap(), Some(Box::new(|p| p.exists())));
        assert!(url.starts_with("hongguo-local://f/"));
        assert_eq!(
            access.resolve_local(&url).unwrap(),
            std::fs::canonicalize(&file).unwrap().to_string_lossy()
        );
        assert!(access.is_valid(&url));
        // Re-register same object returns same id.
        let again = access.local_url(file.to_str().unwrap(), None);
        assert_eq!(again, url);
        // Mutating content invalidates existing capability.
        std::fs::write(&file, b"changed-content").unwrap();
        assert!(!access.is_valid(&url));
        assert!(access.resolve_local(&url).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cors_allows_only_null_file_or_dev_origin() {
        let access = MediaAccess::new(Some("http://localhost:5173"));
        let hdr = access
            .cors_headers(&CorsRequest {
                origin: Some("http://localhost:5173".into()),
                initiator_origin: None,
            })
            .unwrap();
        assert_eq!(hdr[0].1, "http://localhost:5173");
        assert!(access
            .cors_headers(&CorsRequest {
                origin: Some("https://evil.test".into()),
                initiator_origin: None
            })
            .is_none());
        assert!(access
            .cors_headers(&CorsRequest {
                origin: Some("file://".into()),
                initiator_origin: Some("http://localhost:5173".into())
            })
            .is_none());
        assert!(access
            .cors_headers(&CorsRequest {
                origin: Some("null".into()),
                initiator_origin: Some("file://".into())
            })
            .is_some());
        let no_dev = MediaAccess::new(None);
        assert!(no_dev
            .cors_headers(&CorsRequest {
                origin: Some("http://localhost:5173".into()),
                initiator_origin: None
            })
            .is_none());
    }

    #[test]
    fn local_protocol_serves_ranges_head_and_rejects_non_video_or_changed_files() {
        let dir = std::env::temp_dir().join(format!("hg-local-proto-{}", random_uuid()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("video.mp4");
        std::fs::write(&file, b"0123456789").unwrap();
        let txt = dir.join("secret.txt");
        std::fs::write(&txt, b"secret").unwrap();
        let mut access = MediaAccess::new(None);
        let url = access.local_url(file.to_str().unwrap(), Some(Box::new(|p| p.exists())));
        let txt_url = access.local_url(txt.to_str().unwrap(), Some(Box::new(|p| p.exists())));
        let mut req = MediaHttpRequest::new("GET", &url);
        req.origin = Some("null".into());
        let resp = access.handle_local_request(&req);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.header("Content-Length").unwrap(), "10");
        assert_eq!(resp.header("Access-Control-Allow-Origin").unwrap(), "null");
        assert_eq!(resp.body.unwrap(), b"0123456789");
        let mut range = MediaHttpRequest::new("GET", &url);
        range.origin = Some("null".into());
        range.headers.push(("Range".into(), "bytes=2-4".into()));
        let resp = access.handle_local_request(&range);
        assert_eq!(resp.status, 206);
        assert_eq!(resp.header("Content-Range").unwrap(), "bytes 2-4/10");
        assert_eq!(resp.body.unwrap(), b"234");
        let mut head = MediaHttpRequest::new("HEAD", &url);
        head.origin = Some("null".into());
        let resp = access.handle_local_request(&head);
        assert_eq!(resp.status, 200);
        assert!(resp.body.is_none());
        let mut invalid = MediaHttpRequest::new("GET", &url);
        invalid.origin = Some("null".into());
        invalid.headers.push(("Range".into(), "bytes=20-".into()));
        let resp = access.handle_local_request(&invalid);
        assert_eq!(resp.status, 416);
        assert_eq!(resp.header("Content-Range").unwrap(), "bytes */10");
        let mut text_req = MediaHttpRequest::new("GET", &txt_url);
        text_req.origin = Some("null".into());
        assert_eq!(access.handle_local_request(&text_req).status, 403);
        let mut post = MediaHttpRequest::new("POST", &url);
        post.origin = Some("null".into());
        assert_eq!(access.handle_local_request(&post).status, 405);
        let mut evil = MediaHttpRequest::new("GET", &url);
        evil.origin = Some("https://evil.test".into());
        assert_eq!(access.handle_local_request(&evil).status, 403);
        std::fs::write(&file, b"changed-content").unwrap();
        let mut after = MediaHttpRequest::new("GET", &url);
        after.origin = Some("null".into());
        assert_eq!(access.handle_local_request(&after).status, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
