//! Version 2 bodies keep bulk upload/readback bytes out of JSON number arrays.
//! Descriptors and command batches retain their existing serde representation.
use super::{MAX_BODY, Request, Response, TextureCopy, w};
use anyhow::{Result, anyhow, ensure};

fn body(tag: u8, prefix: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    let len = 1usize
        .checked_add(prefix.len())
        .and_then(|n| n.checked_add(bytes.len()))
        .filter(|&n| n <= MAX_BODY)
        .ok_or_else(|| anyhow!("graphics body too large"))?;
    let mut out = Vec::new();
    out.try_reserve_exact(len)?;
    out.push(tag);
    out.extend_from_slice(prefix);
    out.extend_from_slice(bytes);
    Ok(out)
}
fn parts(bytes: &[u8]) -> Result<(u8, &[u8])> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_BODY,
        "invalid graphics body length"
    );
    Ok((bytes[0], &bytes[1..]))
}
fn copy(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(bytes.len())?;
    out.extend_from_slice(bytes);
    Ok(out)
}
pub fn encode_request(request: &Request) -> Result<Vec<u8>> {
    match request {
        Request::WriteBuffer { id, offset, bytes } | Request::MappedWrite { id, offset, bytes } => {
            let tag = if matches!(request, Request::WriteBuffer { .. }) {
                1
            } else {
                3
            };
            let mut prefix = [0; 16];
            prefix[..8].copy_from_slice(&id.to_le_bytes());
            prefix[8..].copy_from_slice(&offset.to_le_bytes());
            body(tag, &prefix, bytes)
        }
        Request::WriteTexture {
            texture,
            bytes,
            layout,
            size,
        } => {
            let metadata = serde_json::to_vec(&(texture, layout, size))?;
            let len = u32::try_from(metadata.len())?;
            let mut prefix = Vec::new();
            prefix.try_reserve_exact(4 + metadata.len())?;
            prefix.extend_from_slice(&len.to_le_bytes());
            prefix.extend_from_slice(&metadata);
            body(2, &prefix, bytes)
        }
        _ => body(0, &[], &serde_json::to_vec(request)?),
    }
}
pub fn decode_request(bytes: &[u8]) -> Result<Request> {
    let (tag, bytes) = parts(bytes)?;
    Ok(match tag {
        0 => serde_json::from_slice(bytes)?,
        1 | 3 => {
            ensure!(bytes.len() >= 16, "truncated graphics buffer write");
            let id = u64::from_le_bytes(bytes[..8].try_into()?);
            let offset = u64::from_le_bytes(bytes[8..16].try_into()?);
            let bytes = copy(&bytes[16..])?;
            if tag == 1 {
                Request::WriteBuffer { id, offset, bytes }
            } else {
                Request::MappedWrite { id, offset, bytes }
            }
        }
        2 => {
            ensure!(bytes.len() >= 4, "truncated graphics texture write");
            let len = u32::from_le_bytes(bytes[..4].try_into()?) as usize;
            let end = 4usize
                .checked_add(len)
                .filter(|&n| n <= bytes.len())
                .ok_or_else(|| anyhow!("invalid graphics texture metadata length"))?;
            let (texture, layout, size): (TextureCopy, w::TexelCopyBufferLayout, w::Extent3d) =
                serde_json::from_slice(&bytes[4..end])?;
            Request::WriteTexture {
                texture,
                layout,
                size,
                bytes: copy(&bytes[end..])?,
            }
        }
        _ => return Err(anyhow!("unknown graphics request body tag")),
    })
}
pub fn encode_response(response: &Response) -> Result<Vec<u8>> {
    match response {
        Response::Bytes(bytes) => body(1, &[], bytes),
        _ => body(0, &[], &serde_json::to_vec(response)?),
    }
}
pub fn decode_response(bytes: &[u8]) -> Result<Response> {
    let (tag, bytes) = parts(bytes)?;
    match tag {
        0 => Ok(serde_json::from_slice(bytes)?),
        1 => Ok(Response::Bytes(copy(bytes)?)),
        _ => Err(anyhow!("unknown graphics response body tag")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_binary_uploads_and_readback_preserve_every_byte_and_u64() {
        let bytes: Vec<u8> = (0..200_000).map(|n| (n * 37) as u8).collect();
        for request in [
            Request::WriteBuffer {
                id: u64::MAX,
                offset: u64::MAX - 1,
                bytes: bytes.clone(),
            },
            Request::MappedWrite {
                id: 3,
                offset: 9,
                bytes: bytes.clone(),
            },
            Request::WriteTexture {
                texture: TextureCopy {
                    id: 1,
                    mip_level: 2,
                    origin: w::Origin3d { x: 3, y: 4, z: 5 },
                    aspect: w::TextureAspect::All,
                },
                bytes: bytes.clone(),
                layout: w::TexelCopyBufferLayout {
                    offset: 8,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(128),
                },
                size: w::Extent3d {
                    width: 64,
                    height: 128,
                    depth_or_array_layers: 2,
                },
            },
        ] {
            let encoded = encode_request(&request).unwrap();
            assert!(encoded.len() < bytes.len() + 512);
            assert_eq!(
                serde_json::to_value(decode_request(&encoded).unwrap()).unwrap(),
                serde_json::to_value(&request).unwrap()
            );
        }
        let response = encode_response(&Response::Bytes(bytes.clone())).unwrap();
        assert_eq!(response.len(), bytes.len() + 1);
        assert!(matches!(decode_response(&response).unwrap(), Response::Bytes(b) if b == bytes));
        assert!(matches!(decode_response(&[1]).unwrap(), Response::Bytes(b) if b.is_empty()));
    }
    #[test]
    fn rejects_truncation_unknown_tags_and_overflowing_metadata() {
        for bad in [
            &[][..],
            &[255],
            &[1],
            &[3, 0],
            &[2, 255, 255, 255, 255],
            &[2, 1, 0, 0, 0],
            &[0, b'{'],
        ] {
            assert!(decode_request(bad).is_err(), "{bad:?}");
        }
        assert!(decode_response(&[]).is_err());
        assert!(decode_response(&[2]).is_err());
        assert!(decode_request(&vec![0; MAX_BODY + 1]).is_err());
        assert!(encode_response(&Response::Bytes(vec![0; MAX_BODY])).is_err());
        assert!(
            matches!(decode_request(&encode_request(&Request::Submit(vec![1,2])).unwrap()).unwrap(), Request::Submit(v) if v==[1,2])
        );
    }
}
