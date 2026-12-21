#!/usr/bin/env python3
"""Verify signed FPL trust docs against the role endpoints and permit scope."""
import argparse, hashlib, json, pathlib, sys
ROOT=pathlib.Path(__file__).resolve().parent

def scope(permit):
    return "unibus-session:"+hashlib.sha256(json.dumps(permit,sort_keys=True,separators=(',',':')).encode()).hexdigest()

def main():
    ap=argparse.ArgumentParser()
    ap.add_argument("--role",required=True,choices=["neo","studio","agora"])
    ap.add_argument("--require-signature",action="store_true")
    a=ap.parse_args()
    expected={
      "neo": [("trust-neo-studio-fpl-records.json","records.neo.fpl","iroh:090479a0581cf594b874b7bd439160db3ff31096d75fa631b28914e0551e51fe","records.studio.fpl","iroh:755192bded2cee5e54616eec0acaa37d5c63d4cde1a7b0647a49021f98c030bb")],
      "studio": [("trust-neo-studio-fpl-records.json","records.neo.fpl","iroh:090479a0581cf594b874b7bd439160db3ff31096d75fa631b28914e0551e51fe","records.studio.fpl","iroh:755192bded2cee5e54616eec0acaa37d5c63d4cde1a7b0647a49021f98c030bb"),("trust-studio-agora-fpl.json","records.studio.fpl","iroh:755192bded2cee5e54616eec0acaa37d5c63d4cde1a7b0647a49021f98c030bb","records.agora.fpl","iroh:42eb6a6591d24d02ebd240c9041e4d7c72aef75fecfbb9cdaa301e391b6833a1")],
      "agora": [("trust-studio-agora-fpl.json","records.studio.fpl","iroh:755192bded2cee5e54616eec0acaa37d5c63d4cde1a7b0647a49021f98c030bb","records.agora.fpl","iroh:42eb6a6591d24d02ebd240c9041e4d7c72aef75fecfbb9cdaa301e391b6833a1")],
    }[a.role]
    failed=False
    for fn,ip,ib,rp,rb in expected:
      p=ROOT/"desired/trust"/fn; d=json.loads(p.read_text()); permit=d["permit"]
      ok=[permit["initiator"]["producer_id"]==ip,permit["initiator"]["key_binding"]==ib,permit["responder"]["producer_id"]==rp,permit["responder"]["key_binding"]==rb,scope(permit) in d["grant"]["statement"].get("scopes",[])]
      if not all(ok): failed=True; print("FAIL",fn,ok); continue
      if a.require_signature:
        try:
          from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
          st=d["grant"]["statement"]; rec=d["grant"]
          # canonical unsigned record, matching mycelium-peer-protocol AccessRecord
          st={k:st[k] for k in ["kind","grant_id","principal","serial","roles","scopes","unix_users","ssh_public_keys","not_before","not_after"] if k in st}
          st={k:st[k] for k in ["kind","grant_id","principal","serial","roles","scopes","unix_users","ssh_public_keys","oidc_audiences","oidc_ssh_key_exchange","not_before","not_after"] if k in st and not (k=="oidc_audiences" and not st[k]) and not (k=="oidc_ssh_key_exchange" and not st[k])}
          payload=json.dumps({"protocol_version":rec["protocol_version"],"statement":st,"signer":rec["signer"]},separators=(',',':')).encode()
          Ed25519PublicKey.from_public_bytes(bytes.fromhex(rec["signer"])).verify(bytes.fromhex(rec["signature"]),payload)
          print("PASS",fn,"signature+scope")
        except Exception as e:
          failed=True; print("FAIL",fn,"signature",e)
      else:
        print("PASS",fn,"scope")
    sys.exit(1 if failed else 0)
if __name__=="__main__": main()
