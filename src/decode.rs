//! Unpack gzip-compressed text answers.
//!
//! The provider sends its EPG (`xmltv.php`) as a gzip file, with or without a
//! `Content-Encoding` header. Go's HTTP client unpacked that transparently;
//! here it is done explicitly: an answer whose body starts with the gzip
//! magic bytes (1f 8b) is unpacked before it is rewritten, cached and sent
//! on. Only used for text answers (API, playlists, EPG), never for streams.

use std::{io, pin::Pin};

use async_compression::tokio::bufread::GzipDecoder;
use bytes::{Bytes, BytesMut};
use futures_util::{Stream, StreamExt, TryStreamExt};
use tokio_util::io::{ReaderStream, StreamReader};

pub type BodyStream = Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send + 'static>>;

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// The body of `resp`, unpacked if it is gzip.
pub async fn body(resp: reqwest::Response) -> BodyStream {
    let s = resp.bytes_stream().map_err(io::Error::other);
    maybe_gunzip(s).await
}

/// Look at the first two bytes; unpack the stream if they are the gzip magic.
pub async fn maybe_gunzip<S>(s: S) -> BodyStream
where
    S: Stream<Item = Result<Bytes, io::Error>> + Send + 'static,
{
    let mut s = Box::pin(s);
    let mut head = BytesMut::new();
    while head.len() < 2 {
        match s.next().await {
            Some(Ok(b)) => head.extend_from_slice(&b),
            Some(Err(e)) => {
                let head = head.freeze();
                return Box::pin(
                    futures_util::stream::iter([Ok(head), Err(e)]).filter(|r| {
                        futures_util::future::ready(!matches!(r, Ok(b) if b.is_empty()))
                    }),
                );
            }
            None => break,
        }
    }
    let head = head.freeze();
    let gz = head.starts_with(&GZIP_MAGIC);
    let full = futures_util::stream::once(async move { Ok(head) }).chain(s);
    if gz {
        let mut dec = GzipDecoder::new(StreamReader::new(full));
        // A gzip file can consist of several members back to back.
        dec.multiple_members(true);
        Box::pin(ReaderStream::with_capacity(dec, 64 * 1024))
    } else {
        Box::pin(full.filter(|r| futures_util::future::ready(!matches!(r, Ok(b) if b.is_empty()))))
    }
}

/// Collect a (possibly gzip) body into memory, up to `max` bytes unpacked.
pub async fn read_limited(resp: reqwest::Response, max: usize) -> Option<Vec<u8>> {
    let mut s = body(resp).await;
    let mut buf = Vec::new();
    while let Some(chunk) = s.next().await {
        buf.extend_from_slice(&chunk.ok()?);
        if buf.len() > max {
            return None;
        }
    }
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    async fn collect(s: BodyStream) -> Vec<u8> {
        s.map(|r| r.unwrap().to_vec()).concat().await
    }

    fn chunks(
        data: &[u8],
        size: usize,
    ) -> impl Stream<Item = Result<Bytes, io::Error>> + Send + 'static {
        let v: Vec<Result<Bytes, io::Error>> = data
            .chunks(size)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect();
        futures_util::stream::iter(v)
    }

    #[tokio::test]
    async fn unpacks_gzip_in_any_chunking() {
        let xml = "<?xml version=\"1.0\"?><tv>".to_string()
            + &"<programme>x</programme>".repeat(5000)
            + "</tv>";
        let gz = gzip(xml.as_bytes());
        for size in [1, 2, 3, 100, 65536] {
            assert_eq!(
                collect(maybe_gunzip(chunks(&gz, size)).await).await,
                xml.as_bytes(),
                "chunk {size}"
            );
        }
    }

    #[tokio::test]
    async fn plain_text_passes_unchanged() {
        let txt = b"#EXTM3U\n#EXTINF:-1,x\nhttp://a/b.ts\n";
        for size in [1, 5, 1000] {
            assert_eq!(
                collect(maybe_gunzip(chunks(txt, size)).await).await,
                txt,
                "chunk {size}"
            );
        }
        assert!(collect(maybe_gunzip(chunks(b"", 1)).await).await.is_empty());
    }

    #[tokio::test]
    async fn two_gzip_members_back_to_back() {
        let mut gz = gzip(b"<tv>");
        gz.extend(gzip(b"</tv>"));
        assert_eq!(
            collect(maybe_gunzip(chunks(&gz, 7)).await).await,
            b"<tv></tv>"
        );
    }
}
