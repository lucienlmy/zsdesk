//! Only a single ZSDesk snapshot in an existing WebDAV directory is touched.
use super::{tr, Account, Snapshot, LIMIT};
use anyhow::{bail, ensure, Context, Result};
use std::{ffi::c_void, fmt::Write as _, ptr};
use windows::{
    core::{w, PCWSTR},
    Win32::Networking::WinHttp::*,
};

const FILE: &str = "ZSDesk-sync.json";
pub(super) struct Endpoint {
    host: String,
    port: u16,
    folder: String,
    #[cfg(test)]
    loopback: bool,
}
pub(super) fn endpoint(url: &str) -> Result<Endpoint> {
    let invalid = tr("请填写现有的 HTTPS 文件夹地址，不含账号、密码、参数或片段");
    ensure!(
        url.len() <= 4096
            && url
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
            && !url
                .chars()
                .any(|c| c.is_control() || matches!(c, '\\' | '?' | '#')),
        "{invalid}"
    );
    let authority = url[8..].split('/').next().unwrap_or_default();
    ensure!(
        !authority.is_empty() && !authority.contains(['@', '%', ' ']) && !authority.ends_with(':'),
        "{invalid}"
    );
    let raw: Vec<_> = url.encode_utf16().collect();
    let mut c = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        dwHostNameLength: u32::MAX,
        dwUserNameLength: u32::MAX,
        dwPasswordLength: u32::MAX,
        ..Default::default()
    };
    unsafe { WinHttpCrackUrl(&raw, 0, &mut c) }.context(invalid)?;
    ensure!(
        c.nPort != 0
            && c.dwUserNameLength == 0
            && c.dwPasswordLength == 0
            && c.dwHostNameLength > 0
            && !c.lpszHostName.is_null(),
        "{invalid}"
    );
    let host = String::from_utf16(unsafe {
        std::slice::from_raw_parts(c.lpszHostName.0, c.dwHostNameLength as usize)
    })?;
    let path = &url[8 + authority.len()..];
    let mut folder = String::new();
    let bytes = path.trim_end_matches('/').as_bytes();
    for (at, &b) in bytes.iter().enumerate() {
        if b == b'%' {
            ensure!(
                bytes
                    .get(at + 1..at + 3)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit)),
                "{invalid}"
            );
        }
        if b.is_ascii_alphanumeric() || b"-._~/%".contains(&b) {
            folder.push(char::from(b));
        } else {
            write!(folder, "%{b:02X}")?;
        }
    }
    folder.push('/');
    Ok(Endpoint {
        host,
        port: c.nPort,
        folder,
        #[cfg(test)]
        loopback: false,
    })
}
pub(super) struct Password(pub Vec<u16>);
impl Drop for Password {
    fn drop(&mut self) {
        for c in &mut self.0 {
            unsafe {
                ptr::write_volatile(c, 0);
            }
        }
    }
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}
struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}
fn handle(v: *mut c_void) -> Result<Handle> {
    if v.is_null() {
        return Err(windows::core::Error::from_thread().into());
    }
    Ok(Handle(v))
}
struct Reply {
    code: u32,
    etag: Option<String>,
    body: Vec<u8>,
}
pub(super) struct Client {
    endpoint: Endpoint,
    user: String,
    password: Password,
}
impl Client {
    pub fn new(account: &Account, password: Password) -> Result<Self> {
        ensure!(account.enabled, "{}", tr("请先启用 WebDAV 同步"));
        ensure!(
            !account.user.contains(['\0', '\r', '\n', ':']) && password.0.last() == Some(&0),
            "{}",
            tr("WebDAV 用户名无效")
        );
        Ok(Self {
            endpoint: endpoint(&account.folder)?,
            user: account.user.clone(),
            password,
        })
    }
    fn send(&self, method: &str, data: Option<&[u8]>, condition: &str) -> Result<Reply> {
        let ep = &self.endpoint;
        #[cfg(not(test))]
        let secure = true;
        #[cfg(test)]
        let secure = !(ep.loopback && ep.host == "127.0.0.1");
        let path = if method == "PROPFIND" {
            ep.folder.clone()
        } else {
            format!("{}{FILE}", ep.folder)
        };
        let path = wide(&path);
        let host = wide(&ep.host);
        let verb = wide(method);
        let flags = WINHTTP_FLAG_REFRESH
            | WINHTTP_FLAG_ESCAPE_DISABLE
            | if secure {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS(0)
            };
        let session = handle(unsafe {
            WinHttpOpen(
                w!("ZSDesk WebDAV"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                None,
                None,
                0,
            )
        })?;
        unsafe {
            WinHttpSetTimeouts(session.0, 5000, 6000, 15000, 15000)?;
        }
        let connection =
            handle(unsafe { WinHttpConnect(session.0, PCWSTR(host.as_ptr()), ep.port, 0) })?;
        let request = handle(unsafe {
            WinHttpOpenRequest(
                connection.0,
                PCWSTR(verb.as_ptr()),
                PCWSTR(path.as_ptr()),
                None,
                None,
                ptr::null(),
                flags,
            )
        })?;
        let req = request.0;
        unsafe {
            WinHttpSetOption(
                Some(req),
                WINHTTP_OPTION_REDIRECT_POLICY,
                Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
            )?;
            WinHttpSetOption(
                Some(req),
                WINHTTP_OPTION_AUTOLOGON_POLICY,
                Some(&WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH.to_ne_bytes()),
            )?;
            WinHttpSetOption(
                Some(req),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&WINHTTP_DISABLE_COOKIES.to_ne_bytes()),
            )?;
            if !self.user.is_empty() {
                let name = wide(&self.user);
                WinHttpSetCredentials(
                    req,
                    WINHTTP_AUTH_TARGET_SERVER,
                    WINHTTP_AUTH_SCHEME_BASIC.0,
                    PCWSTR(name.as_ptr()),
                    PCWSTR(self.password.0.as_ptr()),
                    ptr::null_mut(),
                )?;
            }
        }
        let headers = match method {
            "PUT" => format!("Content-Type: application/json; charset=utf-8\r\n{condition}\r\n"),
            "PROPFIND" => "Depth: 0\r\n".into(),
            _ => "Accept: application/json\r\n".into(),
        };
        let headers = wide(&headers);
        let n = data.map_or(0, |v| v.len() as u32);
        let mut code = 0u32;
        let mut size = 4;
        unsafe {
            WinHttpSendRequest(
                req,
                Some(&headers[..headers.len() - 1]),
                data.map(|b| b.as_ptr().cast()),
                n,
                n,
                0,
            )?;
            WinHttpReceiveResponse(req, ptr::null_mut())?;
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                None,
                Some((&mut code as *mut u32).cast()),
                &mut size,
                ptr::null_mut(),
            )?;
        }
        match code {
            301..=399 => bail!("{}", tr("服务器返回重定向，请填写最终的 WebDAV 文件夹地址")),
            401 | 403 => bail!(
                "{}",
                tr("WebDAV 登录失败或没有权限，请检查用户名和应用密码")
            ),
            409 | 412 | 423 => bail!("{}", tr("云端文件已变化、被锁定或目录不存在，请重新检查")),
            _ => {}
        }
        let mut reply = Reply {
            code,
            etag: None,
            body: Vec::new(),
        };
        if method == "GET" && code == 200 {
            let mut tag = [0u16; 512];
            let mut len = std::mem::size_of_val(&tag) as u32;
            if unsafe {
                WinHttpQueryHeaders(
                    req,
                    WINHTTP_QUERY_ETAG,
                    None,
                    Some(tag.as_mut_ptr().cast()),
                    &mut len,
                    ptr::null_mut(),
                )
            }
            .is_ok()
            {
                let value = String::from_utf16_lossy(&tag[..len as usize / 2]);
                if strong_etag(&value) {
                    reply.etag = Some(value);
                }
            }
            let mut buf = [0u8; 16384];
            loop {
                let mut count = 0;
                unsafe {
                    WinHttpReadData(req, buf.as_mut_ptr().cast(), buf.len() as u32, &mut count)?;
                }
                if count == 0 {
                    break;
                }
                ensure!(
                    reply.body.len() + count as usize <= LIMIT,
                    "{}",
                    tr("同步数据超过 8 MiB")
                );
                reply.body.extend_from_slice(&buf[..count as usize]);
            }
        }
        Ok(reply)
    }
    pub fn test(&self) -> Result<()> {
        let res = self.send("PROPFIND", None, "")?;
        ensure!(
            matches!(res.code, 207 | 200),
            "WebDAV PROPFIND · HTTP {}",
            res.code
        );
        Ok(())
    }
    pub fn read(&self) -> Result<Option<(Snapshot, Option<String>)>> {
        let r = self.send("GET", None, "")?;
        match r.code {
            200 => Ok(Some((Snapshot::decode(&r.body)?, r.etag))),
            404 => Ok(None),
            n => bail!("WebDAV GET · HTTP {n}"),
        }
    }
    pub fn write(&self, bytes: &[u8], prior: Option<&str>) -> Result<()> {
        ensure!(bytes.len() <= LIMIT, "{}", tr("同步数据超过 8 MiB"));
        let condition = match prior {
            None => "If-None-Match: *".to_owned(),
            Some(value) => {
                ensure!(
                    strong_etag(value),
                    "{}",
                    tr("服务器未提供强 ETag，已停止覆盖云端文件")
                );
                format!("If-Match: {value}")
            }
        };
        let r = self.send("PUT", Some(bytes), &condition)?;
        ensure!(
            matches!(r.code, 200 | 201 | 204),
            "WebDAV PUT · HTTP {}",
            r.code
        );
        let after = self.send("GET", None, "")?;
        ensure!(
            after.code == 200 && after.body == bytes,
            "{}",
            tr("上传后校验失败，请检查云端文件")
        );
        Ok(())
    }
}
fn strong_etag(s: &str) -> bool {
    s.len() >= 2
        && s.starts_with('"')
        && s.ends_with('"')
        && s.as_bytes()[1..s.len() - 1]
            .iter()
            .all(|b| *b >= 33 && *b < 127 && *b != b'"')
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };
    #[test]
    fn endpoints_keep_unicode_custom_port_and_reject_embedded_secrets() {
        let url = endpoint("https://dav.example.com:8443/设计 A/100%25/").unwrap();
        assert_eq!(url.host, "dav.example.com");
        assert_eq!(url.port, 8443);
        assert_eq!(url.folder, "/%E8%AE%BE%E8%AE%A1%20A/100%25/");
        assert_eq!(endpoint("https://example.org").unwrap().folder, "/");
        for text in [
            "http://foo.test",
            "https://user:pw@dav.test/",
            "https://dav.test/a?token=abc",
            "https://dav.test/%ZZ",
            "https:///path",
            "file:///tmp/z",
            "https://dav.test/#abc",
            "https://dav.test/\r\n",
        ] {
            assert!(endpoint(text).is_err(), "{text}");
        }
        assert!(strong_etag("\"tag-2\""));
        assert!(!strong_etag("W/\"tag\""));
        assert!(!strong_etag("\"a\r\nx:y\""));
    }
    #[test]
    fn webdav_local_roundtrip_checks_auth_preconditions_and_readback() -> Result<()> {
        let server = TcpListener::bind("127.0.0.1:0")?;
        let port = server.local_addr()?.port();
        let data = super::super::snapshot(
            &std::env::temp_dir()
                .join(format!("zsdesk-dav-empty-{}", std::process::id()))
                .join("session.json"),
        )?
        .encode()?;
        let copy = data.clone();
        let worker = thread::spawn(move || -> Result<()> {
            let mut stored = None;
            for (step, expected) in [
                "PROPFIND", "GET", "PUT", "GET", "GET", "PUT", "GET", "PUT", "GET",
            ]
            .iter()
            .enumerate()
            {
                let (mut stream, _) = server.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                let cut = loop {
                    let n = stream.read(&mut buffer)?;
                    ensure!(n > 0 && bytes.len() < 1024 * 128, "incomplete headers");
                    bytes.extend_from_slice(&buffer[..n]);
                    if let Some(end) = bytes.windows(4).position(|x| x == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8(bytes[..cut].to_vec())?;
                let lower = headers.to_ascii_lowercase();
                let filename = if *expected == "PROPFIND" { "" } else { FILE };
                ensure!(
                    headers.starts_with(&format!("{expected} /test/{filename} HTTP/1.1")),
                    "unexpected request"
                );
                ensure!(
                    lower.contains("authorization: basic "),
                    "authentication missing"
                );
                let size = lower
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap_or("0")
                    .parse::<usize>()?;
                while bytes.len() < cut + size {
                    let n = stream.read(&mut buffer)?;
                    ensure!(n > 0, "body short");
                    bytes.extend_from_slice(&buffer[..n]);
                }
                let mut extra = "";
                let mut body = &[][..];
                let status = match step {
                    0 => {
                        ensure!(lower.contains("depth: 0"), "scope");
                        "207 Multi-Status"
                    }
                    1 => "404 Not Found",
                    2 | 5 => {
                        ensure!(
                            lower.contains(if step == 2 {
                                "if-none-match: *"
                            } else {
                                "if-match: \"demo\""
                            }),
                            "missing write precondition"
                        );
                        ensure!(bytes[cut..] == copy, "payload mismatch");
                        stored = Some(bytes[cut..].to_vec());
                        "201 Created"
                    }
                    7 => "412 Precondition Failed",
                    8 => {
                        extra = "Location: https://example.invalid/\r\n";
                        "302 Found"
                    }
                    _ => {
                        body = stored.as_deref().unwrap();
                        extra = "ETag: \"demo\"\r\n";
                        "200 OK"
                    }
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )?;
                stream.write_all(body)?;
            }
            Ok(())
        });
        let client = Client {
            endpoint: Endpoint {
                host: "127.0.0.1".into(),
                port,
                folder: "/test/".into(),
                loopback: true,
            },
            user: "fixture".into(),
            password: Password(wide("fixture-key")),
        };
        client.test()?;
        assert!(client.read()?.is_none());
        client.write(&data, None)?;
        let (got, tag) = client.read()?.unwrap();
        assert_eq!(got.encode()?, data);
        assert_eq!(tag.as_deref(), Some("\"demo\""));
        client.write(&data, tag.as_deref())?;
        assert!(client.write(&data, tag.as_deref()).is_err());
        assert!(client.read().is_err());
        worker.join().unwrap()?;
        Ok(())
    }
}
