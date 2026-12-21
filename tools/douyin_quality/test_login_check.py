"""Offline tests of only the product's status booleans and transport boundaries."""
import unittest
from unittest.mock import patch
from app.adapters import login_check as check


class Verification(unittest.TestCase):
    profile = {"self": True, "ready": True}
    saved = {"cookie": "sessionid=test-only"}

    def test_own_page(self):
        self.assertEqual(check.classify(dict(self.profile, account=True)), "valid")
        self.assertEqual(check.classify(dict(self.profile, account=True, panel=True)), "unknown")

    def test_signed_out_or_expired(self):
        self.assertEqual(check.classify(dict(self.profile, expired=True)), "expired")
        self.assertEqual(check.classify(dict(self.profile, login=True, panel=True)), "expired")

    def test_challenge_wins(self):
        self.assertEqual(check.classify(dict(self.profile, expired=True, challenge=True)), "verification")

    def test_unrelated_or_loading_or_partial(self):
        for flags in [{}, {"self": True, "account": True}, {"ready": True, "account": True},
                      {"expired": True}, self.profile, dict(self.profile, login=True),
                      dict(self.profile, panel=True), dict(self.profile, expired=True, account=True)]:
            self.assertEqual(check.classify(flags), "unknown")

    def test_missing_and_unreadable_are_distinct(self):
        with patch.object(check.douyin_auth, "load", return_value=None), \
                patch.object(check.douyin_auth, "cookie_path") as file, patch.object(check, "_online") as remote:
            for exists, status in [(False, "missing"), (True, "unknown")]:
                file.return_value.exists.return_value = exists
                self.assertEqual(check.verify(), {"status": status})
            remote.assert_not_called()

    def test_incomplete_saved_login(self):
        with patch.object(check.douyin_auth, "load", return_value={"cookie": "x=y", "extra": {"source":"user-login-window"}}):
            self.assertEqual(check.verify(), {"status": "unknown"})

    def test_timeout_is_not_expiry_and_no_secrets_escape(self):
        with patch.object(check.douyin_auth, "load", return_value=self.saved), \
                patch.object(check, "_online", side_effect=TimeoutError("private")):
            self.assertEqual(check.verify(), {"status": "unknown"})

    def test_changed_during_request(self):
        with patch.object(check.douyin_auth, "load", side_effect=[self.saved, None]), \
                patch.object(check, "_online", return_value="valid"):
            self.assertEqual(check.verify(), {"status": "unknown"})

    def test_no_shared_cache_or_saved_mutation(self):
        with patch.object(check.douyin_auth, "load", return_value=self.saved), \
                patch.object(check, "_online", side_effect=["valid", "expired"]), \
                patch.object(check.douyin_auth, "save") as write:
            self.assertEqual(check.verify(), {"status": "valid"})
            self.assertEqual(check.verify(), {"status": "expired"})
            write.assert_not_called()

    def test_concurrent_request(self):
        with check._check:
            self.assertEqual(check.verify(), {"status": "busy"})

    def test_transient_guest_shell(self):
        states = [dict(self.profile, login=True, panel=True)] * 3 + [dict(self.profile, account=True)] * 3
        def response(ws, method, *args, **kwargs):
            if method == "Runtime.evaluate":
                return {"result":{"value":states.pop(0)}}
            return {}
        with patch.object(check,"_account_page"), patch.object(check,"cdp_call",side_effect=response):
            self.assertEqual(check._online(self.saved), "valid")


if __name__ == "__main__":
    unittest.main()
