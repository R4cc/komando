// Copyright 2016 Pierre-Étienne Meunier
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//!
//! This module exports cipher names for use with [Preferred].
use std::borrow::Borrow;
use std::collections::HashMap;
use std::convert::TryFrom;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::num::Wrapping;
use std::sync::LazyLock;

use aes::{Aes128, Aes192, Aes256};
#[cfg(feature = "aws-lc-rs")]
use aws_lc_rs::aead::{AES_128_GCM as ALGORITHM_AES_128_GCM, AES_256_GCM as ALGORITHM_AES_256_GCM};
use byteorder::{BigEndian, ByteOrder};
use bytes::{Buf, Bytes, BytesMut};
use block::CtrWrapper;
use ctr::Ctr128BE;
use delegate::delegate;
use log::trace;
#[cfg(all(not(feature = "aws-lc-rs"), feature = "ring"))]
use ring::aead::{AES_128_GCM as ALGORITHM_AES_128_GCM, AES_256_GCM as ALGORITHM_AES_256_GCM};
use ssh_encoding::Encode;
use tokio::io::{AsyncRead, AsyncReadExt};

use self::cbc::CbcWrapper;
use crate::Error;
use crate::mac::MacAlgorithm;
use crate::sshbuffer::SSHBuffer;

pub(crate) mod block;
pub(crate) mod cbc;
pub(crate) mod chacha20poly1305;
pub(crate) mod clear;
pub(crate) mod gcm;

use block::SshBlockCipher;
use chacha20poly1305::SshChacha20Poly1305Cipher;
use clear::Clear;
use gcm::GcmCipher;

pub(crate) trait Cipher {
    fn needs_mac(&self) -> bool {
        false
    }
    fn key_len(&self) -> usize;
    fn nonce_len(&self) -> usize {
        0
    }
    fn make_opening_key(
        &self,
        key: &[u8],
        nonce: &[u8],
        mac_key: &[u8],
        mac: &dyn MacAlgorithm,
    ) -> Box<dyn OpeningKey + Send>;
    fn make_sealing_key(
        &self,
        key: &[u8],
        nonce: &[u8],
        mac_key: &[u8],
        mac: &dyn MacAlgorithm,
    ) -> Box<dyn SealingKey + Send>;
}

/// `clear`
pub const CLEAR: Name = Name("clear");
/// `3des-cbc`
#[cfg(feature = "des")]
pub const TRIPLE_DES_CBC: Name = Name("3des-cbc");
/// `aes128-ctr`
pub const AES_128_CTR: Name = Name("aes128-ctr");
/// `aes192-ctr`
pub const AES_192_CTR: Name = Name("aes192-ctr");
/// `aes128-cbc`
pub const AES_128_CBC: Name = Name("aes128-cbc");
/// `aes192-cbc`
pub const AES_192_CBC: Name = Name("aes192-cbc");
/// `aes256-cbc`
pub const AES_256_CBC: Name = Name("aes256-cbc");
/// `aes256-ctr`
pub const AES_256_CTR: Name = Name("aes256-ctr");
/// `aes128-gcm@openssh.com`
pub const AES_128_GCM: Name = Name("aes128-gcm@openssh.com");
/// `aes256-gcm@openssh.com`
pub const AES_256_GCM: Name = Name("aes256-gcm@openssh.com");
/// `chacha20-poly1305@openssh.com`
pub const CHACHA20_POLY1305: Name = Name("chacha20-poly1305@openssh.com");
/// `none`
pub const NONE: Name = Name("none");

pub(crate) static _CLEAR: Clear = Clear {};
#[cfg(feature = "des")]
static _3DES_CBC: SshBlockCipher<CbcWrapper<des::TdesEde3>> = SshBlockCipher(PhantomData);
static _AES_128_CTR: SshBlockCipher<CtrWrapper<Ctr128BE<Aes128>>> = SshBlockCipher(PhantomData);
static _AES_192_CTR: SshBlockCipher<CtrWrapper<Ctr128BE<Aes192>>> = SshBlockCipher(PhantomData);
static _AES_256_CTR: SshBlockCipher<CtrWrapper<Ctr128BE<Aes256>>> = SshBlockCipher(PhantomData);
static _AES_128_GCM: GcmCipher = GcmCipher(&ALGORITHM_AES_128_GCM);
static _AES_256_GCM: GcmCipher = GcmCipher(&ALGORITHM_AES_256_GCM);
static _AES_128_CBC: SshBlockCipher<CbcWrapper<Aes128>> = SshBlockCipher(PhantomData);
static _AES_192_CBC: SshBlockCipher<CbcWrapper<Aes192>> = SshBlockCipher(PhantomData);
static _AES_256_CBC: SshBlockCipher<CbcWrapper<Aes256>> = SshBlockCipher(PhantomData);
static _CHACHA20_POLY1305: SshChacha20Poly1305Cipher = SshChacha20Poly1305Cipher {};

pub static ALL_CIPHERS: &[&Name] = &[
    &CLEAR,
    &NONE,
    #[cfg(feature = "des")]
    &TRIPLE_DES_CBC,
    &AES_128_CTR,
    &AES_192_CTR,
    &AES_256_CTR,
    &AES_128_GCM,
    &AES_256_GCM,
    &AES_128_CBC,
    &AES_192_CBC,
    &AES_256_CBC,
    &CHACHA20_POLY1305,
];

pub(crate) static CIPHERS: LazyLock<HashMap<&'static Name, &(dyn Cipher + Send + Sync)>> =
    LazyLock::new(|| {
        let mut h: HashMap<&'static Name, &(dyn Cipher + Send + Sync)> = HashMap::new();
        h.insert(&CLEAR, &_CLEAR);
        h.insert(&NONE, &_CLEAR);
        #[cfg(feature = "des")]
        h.insert(&TRIPLE_DES_CBC, &_3DES_CBC);
        h.insert(&AES_128_CTR, &_AES_128_CTR);
        h.insert(&AES_192_CTR, &_AES_192_CTR);
        h.insert(&AES_256_CTR, &_AES_256_CTR);
        h.insert(&AES_128_GCM, &_AES_128_GCM);
        h.insert(&AES_256_GCM, &_AES_256_GCM);
        h.insert(&AES_128_CBC, &_AES_128_CBC);
        h.insert(&AES_192_CBC, &_AES_192_CBC);
        h.insert(&AES_256_CBC, &_AES_256_CBC);
        h.insert(&CHACHA20_POLY1305, &_CHACHA20_POLY1305);
        assert_eq!(h.len(), ALL_CIPHERS.len());
        h
    });

#[derive(Debug, PartialEq, Eq, Copy, Clone, Hash)]
pub struct Name(&'static str);
impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        self.0
    }
}

impl Encode for Name {
    delegate! { to self.as_ref() {
        fn encoded_len(&self) -> Result<usize, ssh_encoding::Error>;
        fn encode(&self, writer: &mut impl ssh_encoding::Writer) -> Result<(), ssh_encoding::Error>;
    }}
}

impl Borrow<str> for &Name {
    fn borrow(&self) -> &str {
        self.0
    }
}

impl TryFrom<&str> for Name {
    type Error = ();
    fn try_from(s: &str) -> Result<Name, ()> {
        CIPHERS.keys().find(|x| x.0 == s).map(|x| **x).ok_or(())
    }
}

pub(crate) struct CipherPair {
    pub local_to_remote: Box<dyn SealingKey + Send>,
    pub remote_to_local: Box<dyn OpeningKey + Send>,
}

impl Debug for CipherPair {
    fn fmt(&self, _: &mut std::fmt::Formatter) -> Result<(), std::fmt::Error> {
        Ok(())
    }
}

pub(crate) trait OpeningKey {
    fn packet_length_to_read_for_block_length(&self) -> usize {
        4
    }

    fn decrypt_packet_length(&self, seqn: u32, encrypted_packet_length: &[u8]) -> [u8; 4];

    fn tag_len(&self) -> usize;

    fn open<'a>(&mut self, seqn: u32, ciphertext_and_tag: &'a mut [u8]) -> Result<&'a [u8], Error>;
}

pub(crate) trait SealingKey {
    fn padding_length(&self, plaintext: &[u8]) -> usize;

    fn fill_padding(&self, padding_out: &mut [u8]);

    fn tag_len(&self) -> usize;

    fn seal(&mut self, seqn: u32, plaintext_in_ciphertext_out: &mut [u8], tag_out: &mut [u8]);

    #[allow(clippy::indexing_slicing)] // PacketWriter reserves and sizes the packet buffer first
    fn finish_packet(&mut self, offset: usize, payload_len: usize, buffer: &mut SSHBuffer) {
        let payload_start = offset + PACKET_LENGTH_LEN + PADDING_LENGTH_LEN;
        let payload_end = payload_start + payload_len;

        trace!("writing, seqn = {:?}", buffer.seqn.0);
        let padding_length = self.padding_length(&buffer.buffer[payload_start..payload_end]);
        trace!("padding length {padding_length:?}");
        let packet_length = PADDING_LENGTH_LEN + payload_len + padding_length;
        trace!("packet_length {packet_length:?}");

        // Maximum packet length:
        // https://tools.ietf.org/html/rfc4253#section-6.1
        assert!(packet_length <= u32::MAX as usize);
        BigEndian::write_u32(
            &mut buffer.buffer[offset..offset + PACKET_LENGTH_LEN],
            packet_length as u32,
        );

        assert!(padding_length <= u8::MAX as usize);
        buffer.buffer[offset + PACKET_LENGTH_LEN] = padding_length as u8;
        buffer.buffer.resize(payload_end + padding_length, 0);
        #[allow(clippy::indexing_slicing)] // length checked
        self.fill_padding(&mut buffer.buffer[payload_end..]);
        let tag_offset = buffer.buffer.len();
        buffer.buffer.resize(tag_offset + self.tag_len(), 0);

        #[allow(clippy::indexing_slicing)] // length checked
        let (plaintext, tag) =
            buffer.buffer[offset..].split_at_mut(PACKET_LENGTH_LEN + packet_length);

        self.seal(buffer.seqn.0, plaintext, tag);

        buffer.bytes += payload_len;
        // Sequence numbers are on 32 bits and wrap.
        // https://tools.ietf.org/html/rfc4253#section-6.4
        buffer.seqn += Wrapping(1);
    }

    fn write(&mut self, payload: &[u8], buffer: &mut SSHBuffer) {
        // https://tools.ietf.org/html/rfc4253#section-6
        //
        // The variables `payload`, `packet_length` and `padding_length` refer
        // to the protocol fields of the same names.
        trace!("writing, seqn = {:?}", buffer.seqn.0);

        let padding_length = self.padding_length(payload);
        trace!("padding length {padding_length:?}");
        let packet_length = PADDING_LENGTH_LEN + payload.len() + padding_length;
        trace!("packet_length {packet_length:?}");
        let offset = buffer.buffer.len();

        // Maximum packet length:
        // https://tools.ietf.org/html/rfc4253#section-6.1
        assert!(packet_length <= u32::MAX as usize);
        buffer
            .buffer
            .extend_from_slice(&(packet_length as u32).to_be_bytes());

        assert!(padding_length <= u8::MAX as usize);
        buffer.buffer.push(padding_length as u8);
        buffer.buffer.extend_from_slice(payload);
        let pad_offset = buffer.buffer.len();
        buffer.buffer.resize(pad_offset + padding_length, 0);
        #[allow(clippy::indexing_slicing)] // length checked
        self.fill_padding(&mut buffer.buffer[pad_offset..]);
        let tag_offset = buffer.buffer.len();
        buffer.buffer.resize(tag_offset + self.tag_len(), 0);

        #[allow(clippy::indexing_slicing)] // length checked
        let (plaintext, tag) =
            buffer.buffer[offset..].split_at_mut(PACKET_LENGTH_LEN + packet_length);

        self.seal(buffer.seqn.0, plaintext, tag);

        buffer.bytes += payload.len();
        // Sequence numbers are on 32 bits and wrap.
        // https://tools.ietf.org/html/rfc4253#section-6.4
        buffer.seqn += Wrapping(1);
    }
}

pub(crate) async fn read<R: AsyncRead + Unpin>(
    stream: &mut R,
    buffer: &mut SSHBuffer,
    cipher: &mut (dyn OpeningKey + Send),
) -> Result<usize, Error> {
    if buffer.len == 0 {
        // Komando patch: avoid a heap allocation per incoming SSH packet (probe is 4 or 16 bytes).
        let probe_len = cipher.packet_length_to_read_for_block_length();
        debug_assert!(probe_len <= 16);
        let mut probe = [0u8; 16];
        #[allow(clippy::indexing_slicing)]
        let len = &mut probe[..probe_len];

        stream.read_exact(len).await?;
        trace!("reading, len = {len:?}");
        {
            let seqn = buffer.seqn.0;
            buffer.buffer.clear();
            buffer.buffer.extend_from_slice(len);
            trace!("reading, seqn = {seqn:?}");
            let len = cipher.decrypt_packet_length(seqn, len);
            let len = BigEndian::read_u32(&len) as usize;

            if len > MAXIMUM_PACKET_LEN {
                return Err(Error::PacketSize(len));
            }

            // A valid packet (with its MAC tag) can never be shorter than the
            // block we already read to probe it; a smaller value would shrink
            // the buffer below `l` below and panic on the `buffer.buffer[l..]`
            // slice. Reject it as a protocol error instead. The tag counts:
            // with an EtM MAC and 8-byte blocks (3des-cbc), packet_length can
            // be 8, and the probe also reads the start of the tag.
            if len + PACKET_LENGTH_LEN + cipher.tag_len()
                < cipher.packet_length_to_read_for_block_length()
            {
                return Err(Error::PacketSize(len));
            }

            buffer.len = len + cipher.tag_len();
            trace!("reading, clear len = {:?}", buffer.len);
        }
    }

    let target = buffer.len + 4;
    let l = cipher.packet_length_to_read_for_block_length();
    // Komando patch: read directly into uninitialized spare capacity via `read_buf`
    // instead of zero-filling the entire packet (`resize(..., 0)`) before overwriting it.
    if buffer.buffer.len() < target {
        buffer.buffer.reserve(target - buffer.buffer.len());
        let mut limited = stream.take((target - buffer.buffer.len()) as u64);
        while buffer.buffer.len() < target {
            if limited.read_buf(&mut buffer.buffer).await? == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "early eof",
                )
                .into());
            }
        }
    } else if buffer.buffer.len() > target {
        buffer.buffer.truncate(target);
    }
    let _ = l;

    trace!("read_exact done");
    let seqn = buffer.seqn.0;
    let plaintext = cipher.open(seqn, &mut buffer.buffer)?;

    let padding_length = *plaintext.first().to_owned().unwrap_or(&0) as usize;
    trace!("reading, padding_length {padding_length:?}");
    let plaintext_end = plaintext
        .len()
        .checked_sub(padding_length)
        .ok_or(Error::IndexOutOfBounds)?;
    let payload_len = plaintext_end.saturating_sub(PADDING_LENGTH_LEN);

    // Sequence numbers are on 32 bits and wrap.
    // https://tools.ietf.org/html/rfc4253#section-6.4
    buffer.seqn += Wrapping(1);
    buffer.bytes = buffer.bytes.saturating_add(payload_len);
    buffer.len = 0;

    // Remove the padding
    buffer.buffer.resize(plaintext_end + 4, 0);

    Ok(plaintext_end + 4)
}

/// Komando patch: how much is received at a time, and the least room worth receiving into.
const SLAB: usize = 256 * 1024;
const SLAB_ROOM: usize = 64 * 1024;
/// Komando patch: slabs kept while packets in them are still in use, to receive into again.
const SPARE_SLABS: usize = 4;

/// Komando patch: receives a client's packets. The transport is read straight into a slab, as
/// much as it has; each packet is split off it, decrypted in place, and handed on without a copy.
pub(crate) struct PacketReader {
    /// What was received and not yet handed on.
    received: BytesMut,
    spare: Vec<BytesMut>,
    pub(crate) seqn: Wrapping<u32>,
    /// Payload bytes read with the current keys.
    pub(crate) bytes: usize,
}

impl PacketReader {
    pub(crate) fn new() -> Self {
        Self {
            received: BytesMut::with_capacity(SLAB),
            spare: Vec::new(),
            seqn: Wrapping(0),
            bytes: 0,
        }
    }

    /// The size of the next packet with its length and tag, once enough of it is here to tell.
    fn next_len(&self, cipher: &(dyn OpeningKey + Send)) -> Result<Option<usize>, Error> {
        let probe_len = cipher.packet_length_to_read_for_block_length();
        let Some(probe) = self.received.get(..probe_len) else {
            return Ok(None);
        };
        let packet_len = cipher.decrypt_packet_length(self.seqn.0, probe);
        let packet_len = BigEndian::read_u32(&packet_len) as usize;
        if packet_len > MAXIMUM_PACKET_LEN {
            return Err(Error::PacketSize(packet_len));
        }
        let len = packet_len + PACKET_LENGTH_LEN + cipher.tag_len();
        if len < probe_len {
            return Err(Error::PacketSize(packet_len));
        }
        Ok(Some(len))
    }

    /// Whether `read` has a whole packet to return without waiting.
    pub(crate) fn has_packet(&self, cipher: &(dyn OpeningKey + Send)) -> bool {
        matches!(self.next_len(cipher), Ok(Some(len)) if self.received.len() >= len)
    }

    /// The next packet's payload (past its length and padding length), or `None` if the packet
    /// is shorter than those.
    pub(crate) async fn read<R: AsyncRead + Unpin>(
        &mut self,
        stream: &mut R,
        cipher: &mut (dyn OpeningKey + Send),
    ) -> Result<Option<Bytes>, Error> {
        let len = loop {
            let next = self.next_len(cipher)?;
            if let Some(len) = next
                && self.received.len() >= len
            {
                break len;
            }
            let wanted = next.unwrap_or(0).max(self.received.len() + SLAB_ROOM);
            if self.received.capacity() < wanted {
                self.next_slab(wanted);
            }
            if stream.read_buf(&mut self.received).await? == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "early eof",
                )
                .into());
            }
        };

        let mut packet = self.received.split_to(len);
        let plaintext = cipher.open(self.seqn.0, &mut packet)?;
        let padding_length = *plaintext.first().unwrap_or(&0) as usize;
        let plaintext_end = plaintext
            .len()
            .checked_sub(padding_length)
            .ok_or(Error::IndexOutOfBounds)?;
        let payload_len = plaintext_end.saturating_sub(PADDING_LENGTH_LEN);
        self.seqn += Wrapping(1);
        self.bytes = self.bytes.saturating_add(payload_len);

        packet.truncate(plaintext_end + PACKET_LENGTH_LEN);
        if packet.len() < PACKET_LENGTH_LEN + PADDING_LENGTH_LEN {
            return Ok(None);
        }
        packet.advance(PACKET_LENGTH_LEN + PADDING_LENGTH_LEN);
        Ok(Some(packet.freeze()))
    }

    /// Make room for `wanted` bytes, starting with the ones here: in this slab or a spare one if
    /// nothing handed on from it is in use any more, else in a new one.
    fn next_slab(&mut self, wanted: usize) {
        let capacity = wanted.max(SLAB);
        if self.received.try_reclaim(capacity - self.received.len()) {
            return;
        }
        let spare = self
            .spare
            .iter_mut()
            .position(|slab| slab.try_reclaim(capacity));
        let mut next = match spare {
            Some(index) => self.spare.swap_remove(index),
            None => BytesMut::with_capacity(capacity),
        };
        next.extend_from_slice(&self.received);
        let mut last = std::mem::replace(&mut self.received, next);
        if self.spare.len() < SPARE_SLABS {
            last.clear();
            self.spare.push(last);
        }
    }
}

pub(crate) const PACKET_LENGTH_LEN: usize = 4;

const MINIMUM_PACKET_LEN: usize = 16;
// Keep the transport limit aligned with the 256 KiB channel packet baseline.
const MAXIMUM_PACKET_LEN_BASELINE: usize = 256 * 1024;
const CHANNEL_DATA_PACKET_OVERHEAD: usize = 1 + 4 + 4;
const CHANNEL_EXTENDED_DATA_PACKET_OVERHEAD: usize = CHANNEL_DATA_PACKET_OVERHEAD + 4;
const PADDING_LENGTH_LEN: usize = 1;
// SSH requires at least four bytes of padding; with 16-byte blocks, that means
// a full-size channel packet can need up to 19 bytes of transport padding.
const MAXIMUM_PADDING_LEN: usize = 19;
const MAXIMUM_PACKET_LEN_HEADROOM: usize =
    PADDING_LENGTH_LEN + CHANNEL_EXTENDED_DATA_PACKET_OVERHEAD + MAXIMUM_PADDING_LEN;
const MAXIMUM_PACKET_LEN: usize = MAXIMUM_PACKET_LEN_BASELINE + MAXIMUM_PACKET_LEN_HEADROOM;
// Keep post-decompression growth within the same packet-acceptance model as
// the transport read path.
pub(crate) const MAXIMUM_DECOMPRESSED_PACKET_LEN: usize = MAXIMUM_PACKET_LEN;

#[cfg(feature = "_bench")]
pub mod benchmark;

/// Komando patch: tests of [`PacketReader`].
#[cfg(all(test, any(feature = "ring", feature = "aws-lc-rs")))]
mod packet_reader_tests {
    use super::*;

    /// Packets of all sizes arrive in pieces of all sizes, while some of those handed on earlier,
    /// and so their slabs, are still in use: each payload stays what was sent.
    #[tokio::test]
    async fn packets_survive_any_split_and_slab_reuse() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let gcm = CIPHERS.get(&AES_256_GCM).unwrap();
        let (key, nonce) = (vec![7; gcm.key_len()], vec![9; gcm.nonce_len()]);
        let mac = *crate::mac::MACS.get(&crate::mac::NONE).unwrap();
        let mut sealing = gcm.make_sealing_key(&key, &nonce, &[], mac);
        let mut opening = gcm.make_opening_key(&key, &nonce, &[], mac);

        let mut sent = Vec::new();
        let mut wire = SSHBuffer::new();
        for i in 0..600usize {
            let len = match below(4) {
                0 => 1 + below(40),
                1 => 1 + below(MAXIMUM_PACKET_LEN_BASELINE),
                _ => 32 * 1024,
            };
            let payload: Vec<u8> = (0..len).map(|at| (i * 31 + at) as u8).collect();
            sealing.write(&payload, &mut wire);
            sent.push(payload);
        }

        let (mut server, mut client) = tokio::io::duplex(300 * 1024);
        let wire = wire.buffer.clone();
        let writer = tokio::spawn(async move {
            let mut rest = &wire[..];
            while !rest.is_empty() {
                let (piece, tail) = rest.split_at((1 + below(200_000)).min(rest.len()));
                tokio::io::AsyncWriteExt::write_all(&mut server, piece).await.unwrap();
                rest = tail;
                tokio::task::yield_now().await;
            }
        });

        let mut reader = PacketReader::new();
        let mut held = std::collections::VecDeque::new();
        for (i, payload) in sent.iter().enumerate() {
            let here = reader.has_packet(&*opening);
            let read = reader.read(&mut client, &mut *opening);
            let packet = if here {
                // Without waiting, that is.
                futures::FutureExt::now_or_never(read).expect("a whole packet is here")
            } else {
                read.await
            };
            held.push_back((i, packet.unwrap().unwrap()));
            assert_eq!(held.back().unwrap().1, payload[..], "packet {i}");
            while held.len() > i % 40 {
                let (i, packet) = held.pop_front().unwrap();
                assert_eq!(packet, sent[i][..], "packet {i}, later");
            }
            assert!(reader.spare.len() <= SPARE_SLABS);
        }
        writer.await.unwrap();
        assert!(reader.read(&mut client, &mut *opening).await.is_err(), "the end of the stream");
    }

    #[tokio::test]
    async fn an_oversized_packet_is_refused_before_it_is_received() {
        let mut stream = &(MAXIMUM_PACKET_LEN as u32 + 1).to_be_bytes()[..];
        let mut reader = PacketReader::new();
        let read = reader.read(&mut stream, &mut clear::Key {}).await;
        assert!(matches!(read, Err(Error::PacketSize(_))));
        assert!(reader.received.capacity() <= SLAB);
    }
}

#[cfg(all(test, feature = "des"))]
mod tests {
    use super::*;
    use crate::mac::_HMAC_SHA512_ETM;

    #[tokio::test]
    async fn read_accepts_shortest_3des_etm_packet() {
        let key = [1; 24];
        let iv = [2; 8];
        let mac_key = [3; 64];
        let mut sealing_key = _3DES_CBC.make_sealing_key(&key, &iv, &mac_key, &_HMAC_SHA512_ETM);
        let mut opening_key = _3DES_CBC.make_opening_key(&key, &iv, &mac_key, &_HMAC_SHA512_ETM);

        // With EtM the packet_length is not encrypted, so with 8-byte blocks
        // OpenSSH sends packet_length 8 for a one-byte payload: the padding
        // length, the payload and six bytes of padding.
        let mut packet = vec![0, 0, 0, 8, 6, 52, 0, 0, 0, 0, 0, 0];
        let mut tag = vec![0; sealing_key.tag_len()];
        sealing_key.seal(0, &mut packet, &mut tag);
        packet.extend_from_slice(&tag);

        let mut buffer = SSHBuffer::new();
        let n = read(&mut &packet[..], &mut buffer, opening_key.as_mut())
            .await
            .unwrap();

        #[allow(clippy::indexing_slicing)]
        let payload = &buffer.buffer[5..n];
        assert_eq!(payload, [52]);
    }
}
