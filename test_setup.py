"""Offline configuration regression tests."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import yaml

SCRIPT = Path(__file__).with_name("setup.py").resolve()


class Deployment(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name)
        self.root = self.path / "private"

    def generate(self, *args, success=True):
        result = subprocess.run([sys.executable, SCRIPT, *args], cwd=self.path,
                                capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, success, result.stderr)

    def check_stack(self, base):
        def read(name):
            return (self.root/name).read_text()
        hs = yaml.safe_load(read("homeserver.yaml"))
        rtc = yaml.safe_load(read("livekit.yaml"))
        env = dict(line.split("=", 1) for line in read("rtc.env").splitlines() if line)
        web = json.loads(read("element.json"))["default_server_config"]["m.homeserver"]
        self.assertEqual(self.root.stat().st_mode & 0o777, 0o700)
        self.assertEqual(web["base_url"], base)
        self.assertEqual(hs["public_baseurl"], base+"/")
        self.assertEqual(hs["server_name"], env["LIVEKIT_HS_SERVER_NAME"])
        self.assertEqual(hs["server_name"], web["server_name"])
        self.assertEqual(hs["matrix_rtc"]["transports"][0]["url"], env["LIVEKIT_URL"])
        self.assertEqual(rtc["keys"][env["LIVEKIT_KEY"]], read("sfu-secret"))
        self.assertIn("static-auth-secret="+hs["turn_shared_secret"], read("turnserver.conf"))
        self.assertIn("handle @matrix", read("Caddyfile"))
        self.assertFalse(hs["enable_registration"])
        self.assertFalse(rtc["room"]["auto_create"])
        return hs, rtc

    def test_local(self):
        self.generate("local", "--port", "9999", "--upload", "12")
        hs, rtc = self.check_stack("http://127.0.0.1:9999")
        self.assertEqual(hs["max_upload_size"], "12M")
        self.assertEqual(rtc["rtc"]["tcp_port"], 0)
        original = (self.root/"homeserver.yaml").read_bytes()
        self.generate("local", success=False)
        self.assertEqual(original, (self.root/"homeserver.yaml").read_bytes())

    def test_lan(self):
        self.generate("lan", "192.168.1.37")
        self.check_stack("https://192.168.1.37:8443")
        subprocess.run(["openssl", "verify", "-x509_strict", "-CAfile", "trust/ca.crt", "-verify_ip",
                        "192.168.1.37", "tls/server.crt"], cwd=self.root, check=True)

    def test_public_nat(self):
        self.generate("public", "matrix.example.org", "203.0.113.10", "--bind", "10.0.0.5")
        self.check_stack("https://matrix.example.org")
        self.assertIn("external-ip=203.0.113.10/10.0.0.5", (self.root/"turnserver.conf").read_text())

    def test_bad_input(self):
        for args in [("local", "--port", "8080"), ("lan", "0.0.0.0"),
                     ("public", "invalid/path", "10.0.0.5")]:
            self.generate(*args, success=False)
        self.assertFalse(self.root.exists())


if __name__ == "__main__":
    unittest.main()
