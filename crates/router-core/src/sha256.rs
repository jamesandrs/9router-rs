//! SHA-256 (FIPS 180-4), hand-rolled: the workspace stays
//! dependency-light and this is its only hash (translator tool-id
//! sanitizing, client-key hashing at rest). Verified against the
//! FIPS test vectors in the tests below.

/// SHA-256 hex digest (FIPS 180-4), hand-rolled: the translator
/// crate stays dependency-light and this is its only hash.
#[allow(clippy::too_many_lines)] // FIPS 180-4 round function, one unit
#[must_use]
pub fn hex_digest(data: &[u8]) -> String {
    use std::fmt::Write as _;
    const ROUND_CONSTANTS: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut hash_state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    // Padding above makes the length an exact multiple of 64,
    // so the remainder is always empty (chunks_exact parity).
    let (blocks, remainder) = message.as_chunks::<64>();
    debug_assert_eq!(remainder.len(), 0);
    for block in blocks {
        let mut schedule = [0u32; 64];
        for index in 0..16 {
            schedule[index] = u32::from_be_bytes([
                block[index * 4],
                block[index * 4 + 1],
                block[index * 4 + 2],
                block[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let sigma0 = schedule[index - 15].rotate_right(7)
                ^ schedule[index - 15].rotate_right(18)
                ^ (schedule[index - 15] >> 3);
            let sigma1 = schedule[index - 2].rotate_right(17)
                ^ schedule[index - 2].rotate_right(19)
                ^ (schedule[index - 2] >> 10);
            schedule[index] = schedule[index - 16]
                .wrapping_add(sigma0)
                .wrapping_add(schedule[index - 7])
                .wrapping_add(sigma1);
        }
        let (
            mut state_a,
            mut state_b,
            mut state_c,
            mut state_d,
            mut state_e,
            mut state_f,
            mut state_g,
            mut state_h,
        ) = (
            hash_state[0],
            hash_state[1],
            hash_state[2],
            hash_state[3],
            hash_state[4],
            hash_state[5],
            hash_state[6],
            hash_state[7],
        );
        for index in 0..64 {
            let sigma1 =
                state_e.rotate_right(6) ^ state_e.rotate_right(11) ^ state_e.rotate_right(25);
            let choose = (state_e & state_f) ^ (!state_e & state_g);
            let temp1 = state_h
                .wrapping_add(sigma1)
                .wrapping_add(choose)
                .wrapping_add(ROUND_CONSTANTS[index])
                .wrapping_add(schedule[index]);
            let sigma0 =
                state_a.rotate_right(2) ^ state_a.rotate_right(13) ^ state_a.rotate_right(22);
            let majority = (state_a & state_b) ^ (state_a & state_c) ^ (state_b & state_c);
            let temp2 = sigma0.wrapping_add(majority);
            state_h = state_g;
            state_g = state_f;
            state_f = state_e;
            state_e = state_d.wrapping_add(temp1);
            state_d = state_c;
            state_c = state_b;
            state_b = state_a;
            state_a = temp1.wrapping_add(temp2);
        }
        for (state_word, word) in hash_state.iter_mut().zip([
            state_a, state_b, state_c, state_d, state_e, state_f, state_g, state_h,
        ]) {
            *state_word = state_word.wrapping_add(word);
        }
    }
    hash_state
        .iter()
        .fold(String::with_capacity(64), |mut hex, word| {
            // Writing to a String cannot fail short of OOM abort.
            let _ = write!(hex, "{word:08x}");
            hex
        })
}

#[cfg(test)]
mod tests {
    use super::hex_digest;

    #[test]
    fn fips_vectors() {
        assert_eq!(
            hex_digest(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex_digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    /// Differential vectors vs the system reference
    /// (hashlib/sha256sum, generated 2026-12-23) at every
    /// padding boundary; `sha2` is not in the tree, and this
    /// plus the FIPS vectors is the stated reason no new
    /// dependency is taken for one hash call site.
    #[test]
    fn differential_boundary_vectors() {
        let cases: &[(usize, &str)] = &[
            (
                1,
                "ca358758f6d27e6cf45272937977a748fd88391db679ceda7dc7bf1f005ee879",
            ),
            (
                55,
                "8aa994584139d128848eeebc4e815639ba5ab6e6e39574195a63ac4f14f7c43b",
            ),
            (
                56,
                "ad574708f75c044c9b85de64cb568ee7711ff4f36448c6242f053ba8f6cc2b63",
            ),
            (
                57,
                "5b46e502092be01b1100193e089fdda95638c12e19a1d24f308eb2c3d3ae849d",
            ),
            (
                63,
                "280ed3e8ff1df845b2e7dfe6ac6cee817bef20e783cc65abc41b818b4d2fe076",
            ),
            (
                64,
                "c6ab9724ade5b6a7a1edfffb12f3aa9181351355af8fd08c919952ad211339dd",
            ),
            (
                65,
                "788367c73c7ddf4c53f65e68cc0d943e6227ab55b0e78ba63ace822b1c6301c0",
            ),
            (
                119,
                "3d610547d68216dedf7435a4fb6260353911f6b3fd3f18805ddb8be285d726fe",
            ),
            (
                120,
                "1f80156a804cb7862ad113e8200e9d74499723e7c7854d5f48776d3148e09656",
            ),
            (
                127,
                "192409cd280e14b743642ad1343fbd3e82d9305de72c078117745a679210cc3d",
            ),
            (
                128,
                "cc548ca2dec1f6fe4f58b2e27aa9c7521607df1130d140b55a4dad0665302356",
            ),
            (
                1000,
                "5097e7d587352f5097062ae679f37bda5802d9f875aba14c8cb4d1a188ada179",
            ),
        ];
        for (n, want) in cases {
            let data: Vec<u8> = (0..*n)
                .map(|i| u8::try_from((i * 31 + 7) % 256).expect("byte"))
                .collect();
            assert_eq!(&hex_digest(&data), want, "len {n}");
        }
        // The actual call-site shape: sk- + 64 hex.
        assert_eq!(
            hex_digest(format!("sk-{}", "ab".repeat(32)).as_bytes()),
            "011be1519f9dc126d599c8f67bc459d753d8db165bf64cb87a54166de9aa04a7"
        );
    }
}
