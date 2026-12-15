//! Sign short-lived R2 download and metadata URLs with AWS Signature Version 4.
use anyhow::{Result, ensure};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
const MAX_SIGNED_URL_SECS: u64 = 604800;

pub struct PresignRequest<'a> {
    /// The host name alone, e.g. `<account>.r2.cloudflarestorage.com`.
    pub host: &'a str,
    /// The absolute path, not yet percent-encoded, e.g. `/bucket/dir/file name.bin`.
    pub path: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    /// How long the URL works, counted from `timestamp`.
    pub expires_secs: u64,
    /// When the URL is signed, in seconds since the epoch (UTC).
    pub timestamp: u64,
}

pub fn presign(method: &str, request: &PresignRequest) -> Result<String> {
    ensure!(matches!(method, "HEAD" | "GET"), "R2 downloads only");
    ensure!(
        request.path.starts_with('/'),
        "the path must start with `/`"
    );
    ensure!(
        (1..=MAX_SIGNED_URL_SECS).contains(&request.expires_secs),
        "a signed URL can last from 1 second to 7 days, not {} seconds",
        request.expires_secs
    );
    ensure!(
        !request.access_key_id.is_empty(),
        "the access key id is empty"
    );
    ensure!(
        !request.secret_access_key.is_empty(),
        "the secret access key is empty"
    );

    let (date, time) = utc_stamp(request.timestamp);
    let amz_date = format!("{date}T{time}Z");
    let scope = format!("{date}/{}/{}/aws4_request", request.region, request.service);
    let path = encode(request.path, false);

    // Already in the sorted order the canonical request needs.
    let query = format!(
        "X-Amz-Algorithm=AWS4-HMAC-SHA256\
         &X-Amz-Credential={}\
         &X-Amz-Date={amz_date}\
         &X-Amz-Expires={}\
         &X-Amz-SignedHeaders=host",
        encode(&format!("{}/{scope}", request.access_key_id), true),
        request.expires_secs,
    );

    let canonical_request = format!(
        "{}\n{path}\n{query}\nhost:{}\n\nhost\nUNSIGNED-PAYLOAD",
        method, request.host
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );

    // The signing key is derived step by step so that it is only good for this day,
    // region and service.
    let mut key = hmac(
        format!("AWS4{}", request.secret_access_key).as_bytes(),
        &date,
    );
    for part in [request.region, request.service, "aws4_request"] {
        key = hmac(&key, part);
    }
    let signature = hex::encode(hmac(&key, &string_to_sign));

    Ok(format!(
        "https://{}{path}?{query}&X-Amz-Signature={signature}",
        request.host
    ))
}

fn hmac(key: &[u8], message: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(message.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// Percent-encode as SigV4 wants: everything but letters, digits and `-._~`, with `/`
/// kept in a path and encoded in a query value.
fn encode(text: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            b'/' if !encode_slash => out.push('/'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Seconds since the epoch as (`YYYYMMDD`, `HHMMSS`) in UTC. The date arithmetic is
/// Howard Hinnant's days-to-civil algorithm, used here to avoid a date crate for one
/// conversion.
fn utc_stamp(epoch_secs: u64) -> (String, String) {
    let days = epoch_secs / 86400;
    let secs = epoch_secs % 86400;

    // Shift the epoch to 0000-03-01 so that leap days fall at the end of a year.
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);

    (
        format!("{year:04}{month:02}{day:02}"),
        format!("{:02}{:02}{:02}", secs / 3600, secs % 3600 / 60, secs % 60),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fri, 24 May 2013 00:00:00 GMT, the time in AWS's example.
    const AWS_EXAMPLE_TIME: u64 = 1_369_353_600;

    /// The known answer. This is the worked example in the Amazon S3 API Reference,
    /// "Authenticating Requests: Using Query Parameters (AWS Signature Version 4)":
    /// GET test.txt from examplebucket, valid for 86400 seconds, with the documentation's
    /// example credentials. The signature is the one AWS prints.
    #[test]
    fn reproduces_the_aws_documented_presigned_url() {
        let url = presign(
            "GET",
            &PresignRequest {
                host: "examplebucket.s3.amazonaws.com",
                path: "/test.txt",
                region: "us-east-1",
                service: "s3",
                access_key_id: "AKIAIOSFODNN7EXAMPLE",
                secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
                expires_secs: 86400,
                timestamp: AWS_EXAMPLE_TIME,
            },
        )
        .unwrap();
        assert_eq!(
            url,
            "https://examplebucket.s3.amazonaws.com/test.txt\
             ?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date=20130524T000000Z\
             &X-Amz-Expires=86400\
             &X-Amz-SignedHeaders=host\
             &X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
    }
}
