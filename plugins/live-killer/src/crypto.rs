pub const KEY: [u8; 32] = [
    0xd2, 0x7d, 0xc4, 0xac, 0x34, 0x8c, 0xbc, 0x1a, 0x2e, 0x8b, 0x86, 0xf7, 0x21, 0x16, 0xce,
    0x4b, 0xdc, 0xc0, 0x5f, 0x37, 0x7b, 0x6f, 0x00, 0xda, 0x1e, 0x8c, 0x09, 0xb0, 0x42, 0x77,
    0x3f, 0xfe,
];

pub const NONCE: [u8; 12] = [
    0xfc, 0x84, 0xbb, 0xc8, 0xca, 0x54, 0xcb, 0xee, 0x51, 0x74, 0xe8, 0x21,
];

fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(7);
    return;
}

fn block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut initial = [0u32; 16];
    initial[0] = 0x61707865;
    initial[1] = 0x3320646e;
    initial[2] = 0x79622d32;
    initial[3] = 0x6b206574;
    let mut index = 0usize;
    while index < 8 {
        initial[4 + index] = u32::from_le_bytes([
            key[index * 4],
            key[index * 4 + 1],
            key[index * 4 + 2],
            key[index * 4 + 3],
        ]);
        index += 1;
    }
    initial[12] = counter;
    initial[13] = u32::from_le_bytes([nonce[0], nonce[1], nonce[2], nonce[3]]);
    initial[14] = u32::from_le_bytes([nonce[4], nonce[5], nonce[6], nonce[7]]);
    initial[15] = u32::from_le_bytes([nonce[8], nonce[9], nonce[10], nonce[11]]);
    let mut working = initial;
    let mut round = 0usize;
    while round < 10 {
        quarter_round(&mut working, 0, 4, 8, 12);
        quarter_round(&mut working, 1, 5, 9, 13);
        quarter_round(&mut working, 2, 6, 10, 14);
        quarter_round(&mut working, 3, 7, 11, 15);
        quarter_round(&mut working, 0, 5, 10, 15);
        quarter_round(&mut working, 1, 6, 11, 12);
        quarter_round(&mut working, 2, 7, 8, 13);
        quarter_round(&mut working, 3, 4, 9, 14);
        round += 1;
    }
    let mut output = [0u8; 64];
    let mut word = 0usize;
    while word < 16 {
        let value = working[word].wrapping_add(initial[word]).to_le_bytes();
        output[word * 4] = value[0];
        output[word * 4 + 1] = value[1];
        output[word * 4 + 2] = value[2];
        output[word * 4 + 3] = value[3];
        word += 1;
    }
    return output;
}

pub fn apply(data: &mut [u8]) {
    let mut counter = 1u32;
    let mut offset = 0usize;
    while offset < data.len() {
        let keystream = block(&KEY, counter, &NONCE);
        let chunk_len = std::cmp::min(64, data.len() - offset);
        let mut index = 0usize;
        while index < chunk_len {
            data[offset + index] ^= keystream[index];
            index += 1;
        }
        offset += chunk_len;
        counter = counter.wrapping_add(1);
    }
    return;
}
