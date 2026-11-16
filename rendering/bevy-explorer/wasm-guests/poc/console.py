import json, sys, time, urllib.request, base64
URL = "http://127.0.0.1:15702"
TOKEN = "wasmpoc"
def rpc(method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    req = urllib.request.Request(URL, body, {"content-type": "application/json"})
    return json.load(urllib.request.urlopen(req, timeout=10))
cmd = sys.argv[1]
r = rpc("dcl/console", {"command": cmd, "token": TOKEN})
cid = r["result"]["id"]
for _ in range(100):
    res = rpc("dcl/console_result", {"id": cid, "token": TOKEN})["result"]
    if res.get("done"):
        break
    time.sleep(0.2)
out = res.get("output", "")
if len(sys.argv) > 2:
    s = out
    try:
        j = json.loads(out)
        s = j.get("png") or j.get("data") or j.get("image") or out if isinstance(j, dict) else out
    except Exception:
        pass
    if isinstance(s, str) and s.startswith("data:"):
        s = s.split(",", 1)[1]
    open(sys.argv[2], "wb").write(base64.b64decode(s))
    print("ok", res.get("ok"), "saved", sys.argv[2])
else:
    print("ok", res.get("ok"), out)
