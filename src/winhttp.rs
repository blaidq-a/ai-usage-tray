use std::ptr;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_RETRY_AFTER,
    WINHTTP_QUERY_STATUS_CODE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
};

/// The caller must supply a live WinHTTP request handle.
pub(crate) unsafe fn disable_redirects(request: *mut std::ffi::c_void) -> Result<(), String> {
    let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    if WinHttpSetOption(
        request,
        WINHTTP_OPTION_REDIRECT_POLICY,
        (&policy as *const u32).cast(),
        std::mem::size_of_val(&policy) as u32,
    ) == 0 {
        return Err(format!("WinHTTP redirect policy failed ({})", std::io::Error::last_os_error()));
    }
    Ok(())
}

pub struct HttpResponse {
    pub status: u16,
    pub body: String,
    /// Raw `Retry-After` header (seconds or HTTP date), when the server sent one.
    pub retry_after: Option<String>,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const MAX_BODY: usize = 2 * 1024 * 1024;

fn read_body(
    expected: Option<u64>,
    mut read: impl FnMut(&mut [u8]) -> std::io::Result<usize>,
) -> Result<String, String> {
    let too_large = || crate::i18n::pick("Response exceeds 2 MiB", "Yanıt 2 MiB sınırını aşıyor").to_string();
    if expected.is_some_and(|n| n > MAX_BODY as u64) {
        return Err(too_large());
    }
    let mut body = Vec::new();
    let mut chunk = [0u8; 16384];
    loop {
        let count = read(&mut chunk).map_err(|e| format!("{} ({e})",
            crate::i18n::pick("Response read failed", "Yanıt okunamadı")))?;
        if count == 0 {
            break;
        }
        if body.len() + count > MAX_BODY {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk[..count]);
    }
    if expected.is_some_and(|n| n != body.len() as u64) {
        return Err(crate::i18n::pick("Incomplete response", "Yanıt eksik").into());
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Zero-dependency native Windows HTTPS client via winhttp.dll (TLS 1.2/1.3, system proxy aware).
pub fn https_request(
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
    timeout_ms: i32,
) -> Result<HttpResponse, String> {
    unsafe {
        let ua = to_wide("AIUsageTray/2.0");
        let h_session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if h_session.is_null() {
            return Err("WinHttpOpen failed".to_string());
        }

        WinHttpSetTimeouts(h_session, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let w_host = to_wide(host);
        let h_connect = WinHttpConnect(h_session, w_host.as_ptr(), 443, 0);
        if h_connect.is_null() {
            WinHttpCloseHandle(h_session);
            return Err("WinHttpConnect failed".to_string());
        }

        let w_method = to_wide(method);
        let w_path = to_wide(path);
        let h_request = WinHttpOpenRequest(
            h_connect,
            w_method.as_ptr(),
            w_path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            WINHTTP_FLAG_SECURE,
        );
        if h_request.is_null() {
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("WinHttpOpenRequest failed".to_string());
        }
        if let Err(error) = disable_redirects(h_request) {
            WinHttpCloseHandle(h_request);
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err(error);
        }

        for (k, v) in headers {
            // A CR/LF inside a value (e.g. a multi-line pasted key) would split the header.
            let bad = |s: &str| s.contains(['\r', '\n']);
            let line = to_wide(&format!("{}: {}\r\n", k, v));
            if bad(k)
                || bad(v)
                || WinHttpAddRequestHeaders(
                    h_request,
                    line.as_ptr(),
                    (line.len() - 1) as u32,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                ) == 0
            {
                WinHttpCloseHandle(h_request);
                WinHttpCloseHandle(h_connect);
                WinHttpCloseHandle(h_session);
                return Err(format!("Invalid request header: {}", k));
            }
        }

        let body_bytes = body.map(|b| b.as_bytes()).unwrap_or(&[]);
        let send_ok = WinHttpSendRequest(
            h_request,
            ptr::null(),
            0,
            if body_bytes.is_empty() {
                ptr::null()
            } else {
                body_bytes.as_ptr() as *const _
            },
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        );
        if send_ok == 0 {
            WinHttpCloseHandle(h_request);
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("Network request failed".to_string());
        }

        if WinHttpReceiveResponse(h_request, ptr::null_mut()) == 0 {
            WinHttpCloseHandle(h_request);
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err("No response from server".to_string());
        }

        let mut status_code: u32 = 0;
        let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
        let status_ok = WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status_code as *mut u32 as *mut _,
            &mut status_len,
            ptr::null_mut(),
        );
        if status_ok == 0 || (300..400).contains(&status_code) {
            WinHttpCloseHandle(h_request);
            WinHttpCloseHandle(h_connect);
            WinHttpCloseHandle(h_session);
            return Err(if status_ok == 0 {
                "Missing HTTP status".to_string()
            } else {
                format!("Unexpected HTTP redirect ({status_code})")
            });
        }

        let mut length_text = [0u16; 32];
        let mut length_bytes = std::mem::size_of_val(&length_text) as u32;
        let expected = if method == "HEAD" || status_code == 204 {
            Some(0)
        } else if WinHttpQueryHeaders(
            h_request, WINHTTP_QUERY_CONTENT_LENGTH, ptr::null(),
            length_text.as_mut_ptr().cast(), &mut length_bytes, ptr::null_mut(),
        ) != 0 {
            String::from_utf16_lossy(&length_text[..length_bytes as usize / 2]).trim().parse().ok()
        } else {
            None
        };
        let mut retry_text = [0u16; 64];
        let mut retry_bytes = std::mem::size_of_val(&retry_text) as u32;
        let retry_after = (WinHttpQueryHeaders(
            h_request, WINHTTP_QUERY_RETRY_AFTER, ptr::null(),
            retry_text.as_mut_ptr().cast(), &mut retry_bytes, ptr::null_mut(),
        ) != 0)
            .then(|| String::from_utf16_lossy(&retry_text[..retry_bytes as usize / 2]).trim().to_string())
            .filter(|v| !v.is_empty());
        let body = read_body(expected, |chunk| {
            let mut count = 0;
            if WinHttpReadData(h_request, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut count) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(count as usize)
        });

        WinHttpCloseHandle(h_request);
        WinHttpCloseHandle(h_connect);
        WinHttpCloseHandle(h_session);

        Ok(HttpResponse {
            status: status_code as u16,
            body: body?,
            retry_after,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Read};
    use windows_sys::Win32::Networking::WinHttp::WinHttpQueryOption;

    #[test]
    fn request_redirect_policy_is_never() {
        unsafe {
            let session = WinHttpOpen(ptr::null(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, ptr::null(), ptr::null(), 0);
            assert!(!session.is_null());
            let host = to_wide("localhost");
            let connection = WinHttpConnect(session, host.as_ptr(), 443, 0);
            let request = WinHttpOpenRequest(connection, ptr::null(), ptr::null(), ptr::null(), ptr::null(), ptr::null_mut(), WINHTTP_FLAG_SECURE);
            assert!(!request.is_null());
            let set = disable_redirects(request);
            let mut policy = u32::MAX;
            let mut size = std::mem::size_of_val(&policy) as u32;
            let queried = WinHttpQueryOption(request, WINHTTP_OPTION_REDIRECT_POLICY, (&mut policy as *mut u32).cast(), &mut size);
            WinHttpCloseHandle(request);
            WinHttpCloseHandle(connection);
            WinHttpCloseHandle(session);
            assert!(set.is_ok());
            assert_ne!(queried, 0);
            assert_eq!(policy, WINHTTP_OPTION_REDIRECT_POLICY_NEVER);
            assert!(disable_redirects(ptr::null_mut()).is_err());
        }
    }

    #[test]
    fn response_size_boundary_and_truncation() {
        for (size, expected, ok) in [
            (0, Some(0), true), (3, Some(4), false),
            (MAX_BODY, None, true), (MAX_BODY + 1, None, false),
        ] {
            let mut source = io::repeat(b'a').take(size as u64);
            assert_eq!(read_body(expected, |buf| source.read(buf)).is_ok(), ok);
        }
        assert!(read_body(Some(MAX_BODY as u64 + 1), |_| panic!("unexpected read")).is_err());
    }

    #[test]
    fn read_failure_discards_partial_response() {
        let mut first = true;
        let result = read_body(None, |buf| {
            if std::mem::take(&mut first) {
                buf[0] = b'{';
                return Ok(1);
            }
            Err(io::ErrorKind::ConnectionReset.into())
        });
        assert!(result.is_err());
    }
}
