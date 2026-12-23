use serde_json::Value;
use std::cell::RefCell;

/// Login window navigation allowlist from `account-controller.js`.
pub fn is_allowed_login_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let host = url.host_str().unwrap_or("");
    if host == "hongguoduanju.com" || host.ends_with(".hongguoduanju.com") {
        return true;
    }
    host == "open.douyin.com" && url.path().starts_with("/platform/oauth/")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompleteResult {
    pub success: Option<bool>,
    pub error: Option<String>,
    pub status: Option<String>,
}

pub struct WebLoginObserver<'a> {
    closed: bool,
    running: bool,
    dirty: bool,
    pub read_cookies: Box<dyn FnMut() -> Result<Vec<Cookie>, String> + 'a>,
    pub complete: Box<dyn FnMut(&str) -> CompleteResult + 'a>,
    pub cancel: Box<dyn FnMut() + 'a>,
    pub on_signed_in: Box<dyn FnMut() + 'a>,
    pub on_error: Box<dyn FnMut(&str) + 'a>,
}

impl<'a> WebLoginObserver<'a> {
    pub fn new(
        read_cookies: impl FnMut() -> Result<Vec<Cookie>, String> + 'a,
        complete: impl FnMut(&str) -> CompleteResult + 'a,
        cancel: impl FnMut() + 'a,
        on_signed_in: impl FnMut() + 'a,
        on_error: impl FnMut(&str) + 'a,
    ) -> Self {
        Self {
            closed: false,
            running: false,
            dirty: false,
            read_cookies: Box::new(read_cookies),
            complete: Box::new(complete),
            cancel: Box::new(cancel),
            on_signed_in: Box::new(on_signed_in),
            on_error: Box::new(on_error),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Synchronous equivalent of the JS async `inspect()` lifecycle. Re-entrant calls
    /// while a read/completion is in flight schedule one follow-up pass, matching `dirty`.
    pub fn inspect(&mut self) {
        if self.closed {
            return;
        }
        if self.running {
            self.dirty = true;
            return;
        }
        self.running = true;
        let outcome = self.inspect_once();
        self.running = false;
        match outcome {
            InspectOutcome::Error(message) => {
                if !self.closed {
                    (self.on_error)(&message);
                }
            }
            InspectOutcome::SignedIn => {
                if !self.closed {
                    self.closed = true;
                    (self.on_signed_in)();
                }
            }
            InspectOutcome::None => {}
        }
        if self.dirty && !self.closed && !self.running {
            self.dirty = false;
            self.running = true;
            let outcome = self.inspect_once();
            self.running = false;
            match outcome {
                InspectOutcome::Error(message) => {
                    if !self.closed {
                        (self.on_error)(&message);
                    }
                }
                InspectOutcome::SignedIn => {
                    if !self.closed {
                        self.closed = true;
                        (self.on_signed_in)();
                    }
                }
                InspectOutcome::None => {}
            }
            if self.dirty && !self.closed {
                self.dirty = false;
            }
        }
    }

    fn inspect_once(&mut self) -> InspectOutcome {
        let cookies = match (self.read_cookies)() {
            Ok(v) => v,
            Err(e) => return InspectOutcome::Error(e),
        };
        if self.closed {
            return InspectOutcome::None;
        }
        if !cookies
            .iter()
            .any(|c| (c.name == "sessionid" || c.name == "sessionid_ss") && !c.value.is_empty())
        {
            return InspectOutcome::None;
        }
        let header = cookies
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");
        let result = (self.complete)(&header);
        if !self.closed && result.success == Some(false) {
            return InspectOutcome::Error(
                result
                    .error
                    .unwrap_or_else(|| "账号验证失败，请重试".into()),
            );
        }
        if !self.closed && result.status.as_deref() == Some("signed-in") {
            return InspectOutcome::SignedIn;
        }
        InspectOutcome::None
    }

    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        (self.cancel)();
    }
}

enum InspectOutcome {
    None,
    SignedIn,
    Error(String),
}

/// Parse a cookie header and keep session cookies in first-seen order, later duplicates replace value.
pub fn join_session_cookies(cookies: &[Cookie]) -> String {
    let mut map: Vec<(String, String)> = Vec::new();
    for c in cookies {
        if c.name.is_empty() || c.value.is_empty() {
            continue;
        }
        if let Some(pair) = map.iter_mut().find(|(n, _)| n == &c.name) {
            pair.1 = c.value.clone();
        } else {
            map.push((c.name.clone(), c.value.clone()));
        }
    }
    map.into_iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

#[allow(dead_code)]
pub fn value_to_cookie(v: &Value) -> Option<Cookie> {
    Some(Cookie {
        name: v.get("name")?.as_str()?.to_string(),
        value: v.get("value")?.as_str()?.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn cookie(n: &str, v: &str) -> Cookie {
        Cookie {
            name: n.into(),
            value: v.into(),
        }
    }

    #[test]
    fn ignores_non_session_cookies_and_handles_signed_in() {
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let l1 = log.clone();
        let l2 = log.clone();
        let l3 = log.clone();
        let mut ob = WebLoginObserver::new(
            move || Ok(vec![cookie("foo", "bar")]),
            move |h| {
                l1.borrow_mut().push(format!("complete:{h}"));
                CompleteResult {
                    success: Some(true),
                    error: None,
                    status: Some("signed-in".into()),
                }
            },
            move || l2.borrow_mut().push("cancel".into()),
            move || l3.borrow_mut().push("signed".into()),
            |_| {},
        );
        ob.inspect();
        assert!(!ob.is_closed());
        assert!(log.borrow().is_empty());
        ob.close();
        assert!(ob.is_closed());
        ob.close();
        assert_eq!(log.borrow().as_slice(), &["cancel"]);
    }

    #[test]
    fn completes_and_signs_in_then_ignores_later_callbacks() {
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let l1 = log.clone();
        let l2 = log.clone();
        let l3 = log.clone();
        let mut ob = WebLoginObserver::new(
            move || {
                Ok(vec![
                    cookie("sessionid", "abc"),
                    cookie("sessionid_ss", "def"),
                ])
            },
            move |h| {
                l1.borrow_mut().push(format!("complete:{h}"));
                CompleteResult {
                    success: Some(true),
                    error: None,
                    status: Some("signed-in".into()),
                }
            },
            move || l2.borrow_mut().push("cancel".into()),
            move || l3.borrow_mut().push("signed".into()),
            |_| {},
        );
        ob.inspect();
        assert!(ob.is_closed());
        ob.inspect();
        ob.close();
        assert_eq!(
            log.borrow().as_slice(),
            &["complete:sessionid=abc; sessionid_ss=def", "signed"]
        );
    }

    #[test]
    fn failure_reports_error_and_stays_open() {
        let errors = Rc::new(RefCell::new(Vec::<String>::new()));
        let e = errors.clone();
        let mut ob = WebLoginObserver::new(
            || Ok(vec![cookie("sessionid", "abc")]),
            |_| CompleteResult {
                success: Some(false),
                error: Some("bad".into()),
                status: None,
            },
            || {},
            || {},
            move |m| e.borrow_mut().push(m.into()),
        );
        ob.inspect();
        assert!(!ob.is_closed());
        assert_eq!(errors.borrow().as_slice(), &["bad"]);
    }

    #[test]
    fn missing_session_cookie_does_nothing_and_join_skips_empty() {
        let calls = Rc::new(RefCell::new(0));
        let c = calls.clone();
        let mut ob = WebLoginObserver::new(
            || Ok(vec![cookie("sessionid", ""), cookie("x", "y")]),
            move |_| {
                *c.borrow_mut() += 1;
                CompleteResult {
                    success: Some(true),
                    error: None,
                    status: Some("signed-in".into()),
                }
            },
            || {},
            || {},
            |_| {},
        );
        ob.inspect();
        assert_eq!(*calls.borrow(), 0);
        assert_eq!(
            join_session_cookies(&[cookie("a", "1"), cookie("a", "2"), cookie("b", "3")]),
            "a=2; b=3"
        );
    }

    #[test]
    fn login_url_allowlist_matches_controller_policy() {
        assert!(is_allowed_login_url("https://hongguoduanju.com/"));
        assert!(is_allowed_login_url(
            "https://passport.hongguoduanju.com/login?next=1"
        ));
        assert!(is_allowed_login_url(
            "https://open.douyin.com/platform/oauth/connect/"
        ));
        assert!(!is_allowed_login_url("http://hongguoduanju.com/"));
        assert!(!is_allowed_login_url(
            "https://user:pass@hongguoduanju.com/"
        ));
        assert!(!is_allowed_login_url("https://open.douyin.com/other/"));
        assert!(!is_allowed_login_url(
            "https://evil.example/hongguoduanju.com"
        ));
        assert!(!is_allowed_login_url("javascript:alert(1)"));
    }
}
