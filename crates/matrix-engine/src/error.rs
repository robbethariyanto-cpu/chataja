use matrix_sdk::ruma::api::client::error::{ErrorBody, ErrorKind, RetryAfter};
use matrix_sdk::{ClientBuildError, Error as SdkError, HttpError};
use worker_protocol::{ErrorCode, WorkerError};

pub fn map_sdk_error(err: &SdkError) -> WorkerError {
    match err {
        SdkError::Http(http_err) => map_http_error(http_err),
        SdkError::CryptoStoreError(_) | SdkError::OlmError(_) => WorkerError::new(
            ErrorCode::CryptoStoreError,
            format!("Gagal mengakses penyimpanan kunci E2EE di browser: {err}"),
            false,
            None,
        ),
        _ => WorkerError::new(
            ErrorCode::InternalError,
            format!("Kesalahan Matrix SDK: {err}"),
            true,
            None,
        ),
    }
}

/// Map `matrix_sdk::Error` (CryptoStoreError/OlmError variant) ke WorkerError.
/// Digunakan untuk operasi crypto store seperti get_device / set_local_trust yang
/// langsung mengembalikan CryptoStoreError, bukan SdkError.
pub fn map_crypto_store_error(err: &matrix_sdk::Error) -> WorkerError {
    match err {
        matrix_sdk::Error::CryptoStoreError(_) | matrix_sdk::Error::OlmError(_) => {
            WorkerError::new(
                ErrorCode::CryptoStoreError,
                format!("Gagal mengakses penyimpanan kunci E2EE di browser: {err}"),
                false,
                None,
            )
        }
        _ => WorkerError::new(
            ErrorCode::InternalError,
            format!("Kesalahan Matrix SDK: {err}"),
            true,
            None,
        ),
    }
}

pub fn map_client_build_error(err: &ClientBuildError) -> WorkerError {
    let msg = err.to_string();
    if msg.to_lowercase().contains("indexeddb") {
        WorkerError::new(
            ErrorCode::CryptoStoreError,
            format!("Gagal membuka IndexedDB untuk penyimpanan E2EE: {msg}"),
            false,
            None,
        )
    } else {
        WorkerError::new(
            ErrorCode::NetworkUnreachable,
            format!("Gagal menginisialisasi klien Matrix: {msg}"),
            true,
            Some(3000),
        )
    }
}

pub fn map_http_error(err: &HttpError) -> WorkerError {
    if let Some(client_err) = err.as_client_api_error() {
        let status = client_err.status_code.as_u16();
        match &client_err.body {
            ErrorBody::Standard { kind, message } => match kind {
                ErrorKind::Forbidden { .. } => {
                    return WorkerError::new(
                        ErrorCode::BadCredentials,
                        "Username atau kata sandi salah, atau akun dinonaktifkan.",
                        false,
                        None,
                    );
                }
                ErrorKind::LimitExceeded { retry_after } => {
                    let retry_ms = retry_after
                        .as_ref()
                        .and_then(|r| match r {
                            RetryAfter::Delay(d) => Some(d.as_millis() as u64),
                            _ => None,
                        })
                        .or(Some(10_000));
                    let secs = (retry_ms.unwrap_or(10_000) + 999) / 1000;
                    return WorkerError::new(
                        ErrorCode::RateLimited,
                        format!(
                            "Terlalu banyak percobaan (rate limit). Coba lagi dalam {secs} detik."
                        ),
                        true,
                        retry_ms,
                    );
                }
                ErrorKind::UnknownToken { .. } => {
                    return WorkerError::new(
                        ErrorCode::Unauthorized,
                        "Sesi Anda telah berakhir atau dicabut. Silakan login kembali.",
                        false,
                        None,
                    );
                }
                ErrorKind::NotFound => {
                    return WorkerError::new(
                        ErrorCode::NotFound,
                        "Room atau pengguna tidak ditemukan di homeserver.",
                        false,
                        None,
                    );
                }
                _ => {
                    if status == 401 {
                        return WorkerError::new(
                            ErrorCode::Unauthorized,
                            "Token akses tidak valid. Silakan login kembali.",
                            false,
                            None,
                        );
                    }
                    if status == 429 {
                        return WorkerError::new(
                            ErrorCode::RateLimited,
                            "Homeserver membatasi frekuensi permintaan. Tunggu sebentar.",
                            true,
                            Some(5000),
                        );
                    }
                    return WorkerError::new(
                        ErrorCode::InternalError,
                        format!("Homeserver menolak permintaan ({status}): {message}"),
                        status >= 500,
                        None,
                    );
                }
            },
            ErrorBody::Json(val) => {
                if status == 401 {
                    return WorkerError::new(
                        ErrorCode::Unauthorized,
                        "Token akses tidak valid. Silakan login kembali.",
                        false,
                        None,
                    );
                }
                if status == 429 {
                    return WorkerError::new(
                        ErrorCode::RateLimited,
                        "Homeserver membatasi frekuensi permintaan. Tunggu sebentar.",
                        true,
                        Some(5000),
                    );
                }
                return WorkerError::new(
                    ErrorCode::InternalError,
                    format!("Homeserver menolak permintaan ({status}): {val}"),
                    status >= 500,
                    None,
                );
            }
            ErrorBody::NotJson { .. } => {
                return WorkerError::new(
                    ErrorCode::InternalError,
                    format!("Respons error non-JSON dari homeserver (HTTP {status})."),
                    status >= 500,
                    None,
                );
            }
        }
    }

    WorkerError::new(
        ErrorCode::NetworkUnreachable,
        "Server Matrix tidak dapat dijangkau. Periksa koneksi internet atau status VPS.",
        true,
        Some(3000),
    )
}

pub fn validation_err(message: impl Into<String>) -> WorkerError {
    WorkerError::new(ErrorCode::ValidationError, message, false, None)
}
