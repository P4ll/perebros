use super::{Body, Drive, Request};
use crate::domain::secret;
use std::time::{Duration, Instant};

const LOCK_LIFE: Duration = Duration::from_secs(600);

pub(super) struct Lock {
    pub path: Vec<String>,
    pub token: String,
    deep: bool,
    until: Instant,
}

impl Lock {
    pub(super) fn applies(&self, path: &[String]) -> bool {
        path == self.path || self.deep && path.starts_with(&self.path)
    }

    pub(super) fn xml(&self, root: &str) -> String {
        let depth = if self.deep { "infinity" } else { "0" };
        let seconds = self
            .until
            .saturating_duration_since(Instant::now())
            .as_secs();
        format!(
            "<D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope>\
             <D:depth>{depth}</D:depth><D:timeout>Second-{seconds}</D:timeout>\
             <D:locktoken><D:href>{}</D:href></D:locktoken><D:lockroot><D:href>{root}</D:href></D:lockroot></D:activelock>",
            self.token
        )
    }
}

impl Drive {
    pub(super) fn expire_locks(&mut self) {
        self.locks.retain(|lock| lock.until > Instant::now());
    }

    pub(super) fn acquire(&mut self, request: Request<'_>) -> Result<&Lock, u16> {
        let deep = match request.header("Depth") {
            Some("0") => false,
            None | Some("infinity") => true,
            _ => return Err(400),
        };
        let condition = request.header("If");
        let path = request.path;
        if let Some(index) = self
            .locks
            .iter()
            .position(|lock| lock.path == path && has_token(condition, &lock.token))
        {
            let lock = &mut self.locks[index];
            lock.until = Instant::now() + LOCK_LIFE;
            return Ok(lock);
        }
        if self.locks.len() >= 1024
            || self
                .locks
                .iter()
                .any(|lock| lock.applies(&path) || deep && lock.path.starts_with(&path))
        {
            return Err(423);
        }
        self.locks.push(Lock {
            path,
            token: format!("opaquelocktoken:{}", secret()),
            deep,
            until: Instant::now() + LOCK_LIFE,
        });
        Ok(self.locks.last().unwrap())
    }

    pub(super) fn unlock(&mut self, request: &Request<'_>) -> u16 {
        let token = request.header("Lock-Token").and_then(untag);
        let Some(index) = self
            .locks
            .iter()
            .position(|lock| lock.path == request.path && Some(lock.token.as_str()) == token)
        else {
            return 409;
        };
        self.locks.swap_remove(index);
        204
    }

    pub(super) fn write_operation(&self, request: &Request<'_>) -> Result<&'static str, u16> {
        let condition = request.header("If");
        let mut exact_lock = false;
        for lock in self.locks.iter().filter(|lock| lock.applies(&request.path)) {
            if !has_token(condition, &lock.token) {
                return Err(423);
            }
            exact_lock |= lock.path == request.path;
        }
        if request.method == "MKCOL" {
            return Ok("mkdir");
        }
        // WebDAVFS creates an empty file before opening and locking it for the real PUT.
        if request
            .header("User-Agent")
            .is_some_and(|value| value.starts_with("WebDAVFS/"))
        {
            if exact_lock {
                return Ok("fill");
            }
            if matches!(request.body, Body::Fixed(0)) {
                return Ok("reserve");
            }
        }
        Ok("put")
    }
}

fn has_token(condition: Option<&str>, token: &str) -> bool {
    condition.is_some_and(|condition| {
        condition.split('(').skip(1).any(|list| {
            let Some((values, _)) = list.split_once(')') else {
                return false;
            };
            let mut negated = false;
            for value in values.split_ascii_whitespace() {
                if !negated && untag(value) == Some(token) {
                    return true;
                }
                negated = value == "Not";
            }
            false
        })
    })
}

fn untag(text: &str) -> Option<&str> {
    text.strip_prefix('<')?.strip_suffix('>')
}
