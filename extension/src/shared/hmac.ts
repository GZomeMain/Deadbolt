function hexToBytes(hex: string): Uint8Array {
  const clean = hex.trim();
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) {
    out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

function bytesToHex(bytes: ArrayBuffer): string {
  const arr = new Uint8Array(bytes);
  let hex = "";
  for (let i = 0; i < arr.length; i++) {
    hex += arr[i].toString(16).padStart(2, "0");
  }
  return hex;
}

/**
 * Computes `HMAC-SHA256(session_secret, nonce + ext_id)` as lowercase hex using WebCrypto.
 */
export async function computePongHmac(
  sessionSecretHex: string,
  nonce: string,
  extId: string
): Promise<string> {
  const keyBytes = hexToBytes(sessionSecretHex);
  const cryptoKey = await crypto.subtle.importKey(
    "raw",
    keyBytes.buffer as ArrayBuffer,
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const payload = new TextEncoder().encode(nonce + extId);
  const sig = await crypto.subtle.sign("HMAC", cryptoKey, payload);
  return bytesToHex(sig);
}
