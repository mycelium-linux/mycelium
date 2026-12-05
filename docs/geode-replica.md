# Geode replica profiles

`geode::replica` is the smallest supported path for recipient-scoped credential
materialization to an authorized gateway replica.

It does not replicate the owner-local store, copy raw keys, or share a
fleet-wide secret. It produces a ciphertext-only `ReplicaProfile` for one
explicit X25519 recipient:

```text
RecipientKey (host-local secret, public fingerprint)
  -> ReplicaProfile::seal(profile_id, recipient, entries, now, expires_at)
       ReplicaEnvelope per GeodeRef:
         reference + non-secret SecretMeta in the clear
         X25519 ephemeral + HKDF-SHA256 + ChaCha20-Poly1305 ciphertext
         AAD binds recipient fingerprint, reference, metadata, created/expiry
  -> JSON/file may be carried by Records or VFS
  -> ReplicaProfile::open(recipient, revoked_fingerprints, now)
```

Rules:

- recipient fingerprint mismatch, revoked recipient, expired envelope, tampered
  metadata/ciphertext and wrong key fail closed;
- the profile and envelope JSON never contain plaintext secret bytes;
- rotation re-seals a new ciphertext; it does not reveal or copy the old secret;
- the artifact is ciphertext, so Records/VFS may carry it without becoming a
  secret store;
- this does not issue Geode references, grants or recovery shares, and does not
  make a profile public.

The host still chooses which references/profiles an eligible replica may
receive. Geode purpose allowlists and leases remain the runtime authority.
