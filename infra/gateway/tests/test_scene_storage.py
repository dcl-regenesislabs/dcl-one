import importlib.util
import json
from pathlib import Path
import re
import unittest

import nginx_map

SPEC = importlib.util.spec_from_file_location("gateway", Path(__file__).parents[1] / "gateway.py")
gateway = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(gateway)

TABLE = {"sites": [], "internal": ["/internal/pulse", "/metrics"], "node": [], "aliases": [],
         "deploy": ["/entities", "/content/entities"]}


def render(**env):
    cfg = gateway.settings({"GATEWAY_RESOLVERS": "127.0.0.1", "GATEWAY_DOMAIN": "example.test", **env})
    return gateway.render(TABLE, cfg, "/mime.types")


def scene_storage(**env):
    return render(GATEWAY_MODE="scene-storage", **env)


def block(text, start, begin=None):
    """The body of the brace block that opens at `start` (or ends at `begin`)."""
    begin = text.index(start) + len(start) if begin is None else begin
    depth, index = 1, begin
    while depth:
        depth += {"{": 1, "}": -1}.get(text[index], 0)
        index += 1
    return text[begin:index - 1]


def servers(text):
    return [block(text, "", match.end()) for match in re.finditer(r"\bserver \{", text)]


def storage_server(text):
    return next(body for body in servers(text) if "listen 8081 default_server;" in body)


def storage_location(text):
    return block(storage_server(text), "location / {")


def path(text, request_uri):
    return nginx_map.Request(nginx_map.parse(text), request_uri=request_uri)["scene_storage_path"]


class SceneStorageModeTest(unittest.TestCase):
    def test_both_modes_log_each_request_with_its_time_and_its_upstream_time(self):
        for text in (render(), scene_storage()):
            self.assertEqual(re.findall(r"\baccess_log [^;]+;", text).count("access_log /dev/stdout timed;"), 1)
            self.assertNotIn("access_log /dev/stdout;", text)
            fmt = re.search(r"log_format timed ([^;]+);", text).group(1)
            self.assertIn('"$request" $status $body_bytes_sent', fmt, "the combined fields stay first")
            self.assertTrue(fmt.rstrip().endswith("$request_time $upstream_response_time'"))
        self.assertIn("'$remote_addr - $remote_user", render())
        self.assertIn('"$http_referer" "$http_user_agent"', render())
        self.assertIn("'$realip_remote_addr - $remote_user", scene_storage())

    def test_renders_only_the_storage_server_and_the_health_check(self):
        text = scene_storage()
        found = servers(text)
        self.assertEqual(len(found), 2)
        health = next(body for body in found if "listen 8080 default_server;" in body)
        self.assertIn('location = /_gateway/healthz { access_log off; return 200 "ok\\n"; }', health)
        self.assertIn("location / { return 404; }", health)
        self.assertEqual(re.findall(r"\blisten \S+", text), ["listen 8080", "listen 8081"])
        self.assertEqual(re.findall(r"\bupstream (\w+)", text), ["apis"])
        for name in ["gateway_subdomain", "gateway_uri", "storage_raw_uri", "original_path", "content_root",
                     "storage_trusted", "zone=storage", "sites", "server_name example"]:
            self.assertNotIn(name, text)

    def test_needs_no_sites_upstream(self):
        self.assertIn("server apis:5210 resolve", scene_storage(GATEWAY_SITES_UPSTREAMS=""))

    def test_the_storage_server_answers_any_host_and_names_its_locations_once(self):
        server = storage_server(scene_storage())
        self.assertIn("server_name _;", server)
        names = re.findall(r"^\s*location (.+?) \{$", server, re.M)
        self.assertEqual(names, ["/", "@scene_storage_too_large"])
        self.assertNotIn("healthz", server)

    def test_unknown_modes_are_refused(self):
        for value in ["scene_storage", "full", "Scene-Storage", "scene-storage;"]:
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "GATEWAY_MODE"):
                gateway.settings({"GATEWAY_RESOLVERS": "127.0.0.1", "GATEWAY_MODE": value})

    def test_default_mode_renders_the_full_gateway_unchanged(self):
        default = render()
        self.assertEqual(render(GATEWAY_MODE=""), default)
        cfg = gateway.settings({"GATEWAY_RESOLVERS": "127.0.0.1", "GATEWAY_DOMAIN": "example.test"})
        del cfg["mode"]
        self.assertEqual(gateway.render(TABLE, cfg, "/mime.types"), default)
        self.assertNotIn("8081", default)
        self.assertNotIn("scene_storage", default)


class SceneStoragePathTest(unittest.TestCase):
    def setUp(self):
        self.text = scene_storage()

    def test_scene_storage_paths_are_forwarded_as_sent(self):
        for uri in ["/values", "/values?limit=10&prefix=a", "/values/k", "/values/a%2Fb", "/values/a%3Fb?x=1",
                    "/values/%E2%9C%93", "/players", "/players/0xab/values", "/players/0xab/values/k%2F1",
                    "/env", "/env/API_KEY", "/values?prefix=a//b", "/values?x=/../"]:
            with self.subTest(uri=uri):
                self.assertEqual(path(self.text, uri), uri)
        self.assertIn("proxy_pass http://apis/world-storage$scene_storage_path;", storage_location(self.text))

    def test_other_paths_are_not_found(self):
        for uri in ["/", "/about", "/_gateway/healthz", "/valuesx", "/VALUES", "/world-storage/values",
                    "/storage/values", "/usage/world", "/collaborator", "/exports", "/ping", "/health",
                    "/health/ready", "/internal/pulse", "/metrics", "/content/contents/x"]:
            with self.subTest(uri=uri):
                self.assertEqual(path(self.text, uri), "")
        self.assertIn('if ($scene_storage_path = "") { return 404; }', storage_server(self.text))

    def test_dot_and_empty_segments_are_not_found(self):
        for uri in ["/values/../env", "/values/..", "/values/./k", "/values/.?x=1", "/values/%2e%2E/env",
                    "/values/%2E/k", "/values/.%2E/env", "/values/%2e./env", "/values/.%2e",
                    "/values/k/%2E%2e?x=1", "/players/0xab/values/..", "//values", "/values//k", "/env/k//",
                    "/players//values"]:
            with self.subTest(uri=uri):
                self.assertEqual(path(self.text, uri), "")

    def test_refuses_the_segments_the_public_storage_rewrite_refuses(self):
        public = nginx_map.parse(render())
        for uri in ["/values/../env", "/values/%2e%2E/env", "/values//k", "/values/a%2Fb"]:
            with self.subTest(uri=uri):
                forwarded = nginx_map.Request(public, gateway_subdomain="storage", request_uri=uri)["storage_raw_uri"]
                self.assertEqual(path(self.text, uri) == "", forwarded == "")

    def test_the_allowlist_names_the_services_storage_routes(self):
        router = (Path(__file__).parents[3] / "services/catalyst/worlds/src/storage/mod.rs").read_text()
        mounts = set(re.findall(r'\.route\(\s*"/([^/"]+)', router))
        self.assertTrue({"values", "players", "env"} <= mounts, mounts)


class SceneStorageClientAddressTest(unittest.TestCase):
    def setUp(self):
        self.text = scene_storage(GATEWAY_TRUSTED_PROXY_CIDRS="10.0.0.0/8")

    def test_forwarded_headers_never_name_the_client(self):
        for directive in ["set_real_ip_from", "real_ip_header", "$remote_addr", "$binary_remote_addr",
                          "$http_", "$host"]:
            self.assertNotIn(directive, self.text)
        keys = re.findall(r"limit_(?:req|conn)_zone (\S+)", self.text)
        self.assertEqual(set(keys), {"$realip_remote_addr", "$scene_storage_write_key", "$server_name"})
        maps = nginx_map.parse(self.text)
        for method, expected in [("GET", ""), ("HEAD", ""), ("OPTIONS", ""), ("PUT", "192.0.2.7"),
                                 ("DELETE", "192.0.2.7"), ("POST", "192.0.2.7")]:
            request = nginx_map.Request(maps, request_method=method, realip_remote_addr="192.0.2.7",
                                        remote_addr="198.51.100.9", http_x_forwarded_for="198.51.100.9")
            self.assertEqual(request["scene_storage_write_key"], expected, method)

    def test_every_forwarded_header_is_set_in_the_location(self):
        headers = dict(re.findall(r"proxy_set_header (\S+) (.+);", storage_location(self.text)))
        self.assertEqual(headers, {
            "Host": "$proxy_host", "X-Forwarded-Host": '""', "X-Forwarded-Proto": "http",
            "X-Forwarded-For": "$realip_remote_addr", "X-Real-IP": "$realip_remote_addr",
            "CF-Connecting-IP": "$realip_remote_addr", "True-Client-IP": '""', "Forwarded": '""',
            "X-Catalyst-Admin-Gate": '""', "X-Dcl-Site-Error-Document": '""', "x-original-path": "$request_uri", "Upgrade": '""',
            "Connection": '""'})
        # The full gateway sets no other header the API reads.
        public = set(re.findall(r"proxy_set_header (\S+) ", render()))
        self.assertLessEqual(public, set(headers))


class SceneStorageLimitTest(unittest.TestCase):
    def setUp(self):
        self.text = scene_storage()
        self.location = storage_location(self.text)

    def test_request_rates_match_the_public_storage_budget(self):
        public = render()
        for public_zone, zone in [("storage", "scene_storage"), ("storage_write", "scene_storage_write")]:
            rate = re.search(rf"zone={public_zone}:10m rate=(\d+r/s);", public)[1]
            burst = re.search(rf"limit_req zone={public_zone} burst=(\d+) nodelay;", public)[1]
            self.assertIn(f"zone={zone}:10m rate={rate};", self.text)
            self.assertIn(f"limit_req zone={zone} burst={burst} nodelay;", self.location)

    def test_connections_and_uploads_are_capped(self):
        self.assertIn("limit_conn_zone $realip_remote_addr zone=scene_storage_connections:10m;", self.text)
        self.assertIn("limit_conn_zone $scene_storage_write_key zone=scene_storage_uploads:10m;", self.text)
        self.assertIn("limit_conn_zone $server_name zone=scene_storage_total:1m;", self.text)
        self.assertIn("limit_conn scene_storage_connections 16;", self.location)
        self.assertIn("limit_conn scene_storage_uploads 4;", self.location)
        self.assertIn("limit_conn scene_storage_total 256;", self.location)
        self.assertIn("limit_req_status 429;", self.text)
        self.assertIn("limit_conn_status 429;", self.text)

    def test_body_cap_answers_the_services_json(self):
        self.assertIn(f"client_max_body_size {gateway.STORAGE_BODY_CAP_BYTES};", self.location)
        self.assertIn("error_page 413 = @scene_storage_too_large;", self.location)
        answer = block(self.text, "location @scene_storage_too_large {")
        self.assertIn("default_type application/json;", answer)
        body = re.search(r"return 413 '(.*)';", answer)[1]
        self.assertEqual(json.loads(body), gateway.STORAGE_TOO_LARGE)
        self.assertIn(f"return 413 '{body}';", render())

    def test_answers_are_not_buffered_to_disk(self):
        for directive in ["proxy_buffering off;", "proxy_max_temp_file_size 0;"]:
            self.assertIn(directive, self.text)
        # Request bodies stay buffered, so the body cap holds before the service sees a byte.
        self.assertNotIn("proxy_request_buffering", self.text)

    def test_timeouts_are_short(self):
        server = storage_server(self.text)
        for directive in ["client_header_timeout 10s;", "client_body_timeout 10s;", "keepalive_timeout 15s;",
                          "send_timeout 10s;"]:
            self.assertIn(directive, server)
        for directive in ["proxy_connect_timeout 5s;", "proxy_read_timeout 30s;"]:
            self.assertIn(directive, self.location)


if __name__ == "__main__":
    unittest.main()
