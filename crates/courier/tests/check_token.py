"""Checks a token as an outsider would, with PyJWT: check_token.py <key set> <token> <issuer> <audience>"""
import json
import sys

import jwt

keys, token, issuer, audience = sys.argv[1:]
token = open(token).read()
keys = jwt.PyJWKSet.from_dict(json.load(open(keys)))
kid = jwt.get_unverified_header(token)["kid"]
key = next((k for k in keys.keys if k.key_id == kid), None)
if key is None:
    sys.exit(f"no public key {kid}")
need = ["exp", "iat", "nbf", "iss", "sub", "aud", "jti"]


def read(**other):
    how = {"algorithms": ["RS256"], "issuer": issuer, "audience": audience, "options": {"require": need}}
    return jwt.decode(token, key.key, **{**how, **other})


claims = read()
for other in ({"audience": "somebody-else"}, {"issuer": issuer + "/"}):
    try:
        read(**other)
    except jwt.InvalidTokenError:
        continue
    sys.exit(f"accepted with {other}")
print(claims["sub"], "for", claims["aud"], "by key", kid)
