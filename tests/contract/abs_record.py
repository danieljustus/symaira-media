#!/usr/bin/env python3
"""Records the Audiobookshelf answers the takeover reads (GET only) into the unit test fixtures.
Needs the contract environment (`abs_setup.py` wrote CONTRACT_ENV/abs.json). API tokens in the
answers are replaced, nothing else is changed.

    python3 -I abs_record.py CONTRACT_ENV OUT_DIR
"""

import json
import os
import sys
import urllib.request

SECRET_KEYS = {"token", "accessToken", "refreshToken"}


def scrub(v):
    if isinstance(v, dict):
        return {k: ("REDACTED" if k in SECRET_KEYS and x else scrub(x)) for k, x in v.items()}
    if isinstance(v, list):
        return [scrub(x) for x in v]
    return v


def main():
    env, out = sys.argv[1:3]
    cfg = json.load(open(os.path.join(env, "abs.json")))

    def get(path):
        req = urllib.request.Request(cfg["url"] + path, headers={"Authorization": "Bearer " + cfg["token"]})
        return json.loads(urllib.request.urlopen(req, timeout=60).read())

    def save(name, value):
        with open(os.path.join(out, name), "w") as f:
            json.dump(scrub(value), f, indent=1, ensure_ascii=False)
            f.write("\n")

    os.makedirs(out, exist_ok=True)
    save("libraries.json", get("/api/libraries"))
    save("items.json", get(f"/api/libraries/{cfg['library_id']}/items?limit=50&page=0"))
    users = get("/api/users")
    save("users.json", users)
    for u in users["users"]:
        save(f"user_{u['username']}.json", get(f"/api/users/{u['id']}"))
    for title, item in cfg["items"].items():
        save("item_" + title.split()[-1].lower() + ".json", get(f"/api/items/{item}?expanded=1"))


if __name__ == "__main__":
    main()
