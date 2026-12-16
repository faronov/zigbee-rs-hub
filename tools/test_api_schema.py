"""Tests of tools/api_schema.py: the validator, the compatibility rules, the generator's checks."""

import copy
import importlib.util
import json
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("api_schema", HERE / "api_schema.py")
api_schema = importlib.util.module_from_spec(spec)
sys.modules["api_schema"] = api_schema
spec.loader.exec_module(api_schema)


def schema() -> dict:
    """A small schema in the generated layout."""
    return {
        "x-api-version": "1.4",
        "x-topics": {"devices": {}},
        "$defs": {
            "frames": {},
            "requests": {
                "devices/get": {
                    "type": "object",
                    "properties": {"id": {"type": "integer"}, "type": {"const": "devices/get"}, "device": {"type": "string"}},
                    "required": ["id", "type", "device"],
                    "additionalProperties": False,
                },
            },
            "results": {
                "devices/get": {
                    "type": "object",
                    "properties": {"id": {"type": "string"}, "power": {"type": "string", "enum": ["mains", "battery"]}},
                    "required": ["id", "power"],
                },
            },
            "events": {},
        },
    }


class ValidatorTest(unittest.TestCase):
    def test_keywords(self):
        root = {"$defs": {"a/b": {"type": "object", "properties": {"n": {"type": "integer", "minimum": 0}}, "required": ["n"], "additionalProperties": False}}}
        v = api_schema.Validator(root)
        target = {"$ref": "#/$defs/a~1b"}
        self.assertEqual(v.errors({"n": 1}, target), [])
        self.assertIn("missing n", v.errors({}, target)[0])
        self.assertIn("unknown field x", v.errors({"n": 1, "x": 2}, target)[0])
        self.assertIn("< 0", v.errors({"n": -1}, target)[0])
        self.assertIn("is not integer", v.errors({"n": "1"}, target)[0])
        self.assertIn("is not integer", v.errors({"n": True}, target)[0])

    def test_if_then_and_placeholders(self):
        s = {"if": {"properties": {"success": {"const": False}}}, "then": {"required": ["error"]}}
        v = api_schema.Validator({})
        self.assertEqual(v.errors({"success": True}, s), [])
        self.assertTrue(v.errors({"success": False}, s))
        self.assertTrue(api_schema.Validator({}).errors("<volatile>", {"type": "integer"}))
        self.assertEqual(api_schema.Validator({}, placeholders=True).errors("<volatile>", {"type": "integer"}), [])

    def test_unsupported_keywords_found(self):
        self.assertEqual(api_schema.keywords_used({"type": "object", "properties": {"format": {"type": "string"}}}), [])
        self.assertEqual(api_schema.keywords_used({"type": "string", "format": "date-time"}), ["#: format"])


class CompatTest(unittest.TestCase):
    def breaking(self, new: dict, old: dict | None = None) -> list[str]:
        return api_schema.compat(old or schema(), new)[0]

    def test_same_is_compatible(self):
        self.assertEqual(self.breaking(schema()), [])

    def test_optional_parameter_and_result_field_are_additive(self):
        new = schema()
        new["$defs"]["requests"]["devices/get"]["properties"]["verbose"] = {"type": "boolean"}
        new["$defs"]["results"]["devices/get"]["properties"]["lqi"] = {"type": "integer"}
        breaking, added = api_schema.compat(schema(), new)
        self.assertEqual(breaking, [])
        self.assertIn("requests/devices/get.verbose", added)
        self.assertIn("results/devices/get.lqi", added)

    def test_removed_request_breaks(self):
        new = schema()
        del new["$defs"]["requests"]["devices/get"]
        self.assertIn("requests/devices/get: removed", self.breaking(new))

    def test_newly_required_parameter_breaks(self):
        new = schema()
        r = new["$defs"]["requests"]["devices/get"]
        r["properties"]["force"] = {"type": "boolean"}
        r["required"].append("force")
        self.assertIn("requests/devices/get: force newly required", self.breaking(new))

    def test_parameter_type_narrowed_breaks(self):
        old = schema()
        old["$defs"]["requests"]["devices/get"]["properties"]["device"] = {"type": ["string", "integer"]}
        self.assertTrue(self.breaking(schema(), old))

    def test_result_field_no_longer_sent_breaks(self):
        new = schema()
        new["$defs"]["results"]["devices/get"]["required"] = ["id"]
        self.assertIn("results/devices/get: power no longer always sent", self.breaking(new))

    def test_result_field_may_be_null_breaks(self):
        new = schema()
        new["$defs"]["results"]["devices/get"]["properties"]["id"] = {"type": ["string", "null"]}
        self.assertTrue(any("may now be" in b for b in self.breaking(new)))

    def test_new_enum_value_in_a_result_breaks(self):
        new = schema()
        new["$defs"]["results"]["devices/get"]["properties"]["power"]["enum"].append("solar")
        self.assertTrue(any("new values ['solar']" in b for b in self.breaking(new)))

    def test_new_request_type_needs_a_minor(self):
        new = schema()
        new["$defs"]["requests"]["devices/ping"] = {"type": "object"}
        self.assertTrue(any("need a new API minor" in b for b in self.breaking(new)))
        new["x-api-version"] = "1.5"
        self.assertEqual(self.breaking(new), [])

    def test_older_version_breaks_and_a_new_major_is_not_compared(self):
        new = schema()
        new["x-api-version"] = "1.3"
        self.assertIn("API version 1.3 is older than 1.4", self.breaking(new))
        new = copy.deepcopy(schema())
        new["x-api-version"] = "2.0"
        del new["$defs"]["requests"]["devices/get"]
        self.assertEqual(self.breaking(new), [])


class GenerateTest(unittest.TestCase):
    def source(self, **requests):
        r = api_schema.load_source()
        return SimpleNamespace(
            REQUESTS=requests,
            DEFS={},
            CLIENT_FRAMES={},
            SERVER_FRAMES={},
            EVENTS={},
            JOB_RESULTS={},
            TOPIC_FEATURES={},
            R=r.R,
        )

    def test_the_code_and_the_source_must_agree(self):
        src = api_schema.load_source()
        source = self.source(**{"devices/get": src.R("A device", {"device": {"type": "integer"}}), "gone/x": src.R("Gone")})
        inventory = {
            "api_version": "1.4",
            "topics": ["devices"],
            "requests": {"devices/get": {"engine": True, "required": {"device": ["string"]}}, "new/x": {}},
        }
        schema_, problems = api_schema.generate(source, inventory, "1.5")
        text = "\n".join(problems)
        self.assertIn("inventory.json is API 1.4, messages.rs 1.5", text)
        self.assertIn("new/x: handled by the hub, missing from", text)
        self.assertIn("gone/x: in source.py, but the hub does not handle it", text)
        self.assertIn("devices/get: device is ['integer'] in source.py, the parser takes ['string']", text)
        self.assertEqual(schema_["$defs"]["requests"]["devices/get"]["required"], ["id", "type", "device"])

    def test_parser_required_parameters_come_from_the_inventory(self):
        src = api_schema.load_source()
        source = self.source(**{"devices/get": src.R("A device", complete=True)})
        inventory = {"api_version": "1.4", "topics": [], "requests": {"devices/get": {"engine": True, "required": {"device": ["string"]}}}}
        schema_, problems = api_schema.generate(source, inventory, "1.4")
        self.assertEqual(problems, [])
        r = schema_["$defs"]["requests"]["devices/get"]
        self.assertEqual(r["properties"]["device"], {"type": "string"})
        self.assertFalse(r["additionalProperties"])
        v = api_schema.Validator(schema_)
        self.assertEqual(v.errors({"id": 1, "type": "devices/get", "device": "zb:1"}, {"$ref": "#/$defs/request"}), [])
        self.assertTrue(v.errors({"id": 1, "type": "devices/get"}, {"$ref": "#/$defs/request"}))

    def test_session_results_are_checked_by_their_request(self):
        s = schema()
        s["$defs"]["frames"] = {"result": {"type": "object", "required": ["type", "id", "success"]}}
        s["$defs"]["request"] = {"type": "object", "required": ["id", "type"]}
        s["$defs"]["job_results"] = {}
        frames = [
            ("send", {"id": 1, "type": "devices/get", "device": "zb:1"}),
            ("recv", {"type": "result", "id": 1, "success": True, "result": {"id": "zb:1", "power": "solar"}}),
        ]
        errs = api_schema.validate_session(s, frames)
        self.assertEqual(len(errs), 1)
        self.assertIn("result of devices/get: /result/power", errs[0])
        self.assertIn("sent as invalid", api_schema.validate_session(s, [("invalid", {"id": 2, "type": "x"})])[0])


class WebUiTest(unittest.TestCase):
    def test_web_calls_off_the_schema_are_found(self):
        calls = [
            ("index.html", "devices/get", {"device"}),
            ("index.html", "devices/get", {"device", "verbose"}),
            ("index.html", "devices/ping", None),
            ("index.html", "devices/get", None),
        ]
        problems = api_schema.web_problems(schema(), calls)
        self.assertEqual(len(problems), 2, problems)
        self.assertIn("devices/get with ['verbose']", problems[0])
        self.assertIn("devices/ping, which the schema does not have", problems[1])

    def test_the_web_ui_is_scanned(self):
        types = {ty for _, ty, _ in api_schema.web_calls()}
        self.assertIn("network/permit_join", types)


class RepositoryTest(unittest.TestCase):
    def test_firmware_hooks_are_found(self):
        hooks = api_schema.platform_types()
        for ty in ("firmware/safeboot", "storage/claim", "ncp/update/restore"):
            self.assertIn(ty, hooks)

    def test_released_schemas_parse(self):
        for p in sorted(api_schema.RELEASED.glob("*.schema.json")):
            self.assertIn("x-api-version", json.loads(p.read_text()), p)


if __name__ == "__main__":
    unittest.main()
