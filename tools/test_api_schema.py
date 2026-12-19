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

    def test_const_and_enum_compare_json_types(self):
        v = api_schema.Validator({})
        self.assertTrue(v.errors(1, {"const": True}))
        self.assertTrue(v.errors(True, {"const": 1}))
        self.assertTrue(v.errors(True, {"enum": [1, 0]}))
        self.assertTrue(v.errors(0, {"enum": [False]}))
        self.assertTrue(v.errors({"a": 1}, {"const": {"a": True}}))
        self.assertEqual(v.errors(1.0, {"const": 1}), [])
        self.assertEqual(v.errors(True, {"enum": [True, 1]}), [])
        self.assertEqual(v.errors([1, "x"], {"const": [1, "x"]}), [])

    def test_exclusive_limits(self):
        v = api_schema.Validator({})
        self.assertTrue(v.errors(0, {"exclusiveMinimum": 0}))
        self.assertTrue(v.errors(10, {"exclusiveMaximum": 10}))
        self.assertEqual(v.errors(5, {"exclusiveMinimum": 0, "exclusiveMaximum": 10}), [])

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


def real() -> dict:
    """The generated schema."""
    return json.loads(api_schema.SCHEMA.read_text())


class UpdaterInstallFramesTest(unittest.TestCase):
    """firmware/updater/* (API 1.14) on the generated schema: what the firmware requires is required."""

    def test_begin_chunk_end_abort_need_their_fields(self):
        rel = {"statement": "zigbee-rs-release-image 1\n", "signature": {"alg": "ed25519", "key_id": "00", "signature": "AA=="}}
        ok = [
            {"id": 1, "type": "firmware/updater/begin", "size": 876336, "sha256": "ab" * 32, "release": rel},
            {"id": 2, "type": "firmware/updater/chunk", "install": 3, "offset": 0, "data": "AAAA"},
            {"id": 3, "type": "firmware/updater/end", "install": 3},
            {"id": 4, "type": "firmware/updater/abort", "install": 3},
        ]
        bad = [
            {"id": 5, "type": "firmware/updater/begin", "size": 876336},
            {"id": 6, "type": "firmware/updater/begin", "release": rel},
            {"id": 7, "type": "firmware/updater/begin", "size": 1, "release": {"statement": "x"}},
            {"id": 8, "type": "firmware/updater/chunk", "offset": 0, "data": "AAAA"},
            {"id": 9, "type": "firmware/updater/chunk", "install": 3, "data": "AAAA"},
            {"id": 10, "type": "firmware/updater/end"},
            {"id": 11, "type": "firmware/updater/abort"},
        ]
        frames = [("send", f) for f in ok] + [("invalid", f) for f in bad]
        self.assertEqual(api_schema.validate_session(real(), frames), [])


class CompatNarrowingTest(unittest.TestCase):
    """Narrowings of what clients send, widenings of what the hub sends,
    on the generated schema (its `$ref`s and alternatives)."""

    def breaking(self, change, old=None) -> list[str]:
        new = copy.deepcopy(old or real())
        change(new["$defs"])
        return api_schema.compat(old or real(), new)[0]

    def assertBreaks(self, change, where: str, old=None):
        found = self.breaking(change, old)
        self.assertTrue(any(b.startswith(where) for b in found), found)

    def test_the_generated_schema_is_compatible_with_itself(self):
        self.assertEqual(api_schema.compat(real(), real())[0], [])

    def test_request_limit_tightened_breaks(self):
        def change(d):
            d["requests"]["network/permit_join"]["properties"]["duration_s"]["maximum"] = 10

        self.assertBreaks(change, "requests/network/permit_join.duration_s: maximum 255 → 10")

    def test_request_limit_loosened_is_compatible(self):
        def change(d):
            p = d["requests"]["network/permit_join"]["properties"]["duration_s"]
            p["maximum"] = 300
            del p["minimum"]

        self.assertEqual(self.breaking(change), [])

    def test_request_exclusive_limit_breaks(self):
        def change(d):
            d["requests"]["network/permit_join"]["properties"]["duration_s"]["exclusiveMaximum"] = 255

        self.assertBreaks(change, "requests/network/permit_join.duration_s: maximum")

    def test_request_pattern_breaks(self):
        def change(d):
            d["requests"]["devices/get"]["properties"]["device"]["pattern"] = "^zb:"

        self.assertBreaks(change, "requests/devices/get.device: pattern None → '^zb:'")

    def test_request_length_const_and_enum_narrowed_break(self):
        def length(d):
            d["requests"]["devices/get"]["properties"]["device"]["minLength"] = 4

        def const(d):
            d["requests"]["devices/get"]["properties"]["device"]["const"] = "zb:0"

        def enum(d):
            d["requests"]["gp/bindings/create"]["properties"]["executor"]["enum"].remove("hub")

        self.assertBreaks(length, "requests/devices/get.device: minLength none → 4")
        self.assertBreaks(const, "requests/devices/get.device: values any refused now")
        self.assertBreaks(enum, "requests/gp/bindings/create.executor: values ['hub'] refused now")

    def test_request_number_to_integer_breaks_integer_to_number_does_not(self):
        def number(d):
            d["requests"]["hub/logs"]["properties"]["lines"]["type"] = "number"

        def integer(d):
            d["requests"]["hub/logs"]["properties"]["lines"]["type"] = "integer"

        old = copy.deepcopy(real())
        number(old["$defs"])
        self.assertBreaks(integer, "requests/hub/logs.lines: takes ['integer'] now, took ['number']", old)
        self.assertEqual(self.breaking(number), [])

    def test_request_unknown_fields_checked_now_break(self):
        def change(d):
            d["requests"]["hub/logs"]["additionalProperties"] = {"type": "integer"}

        self.assertBreaks(change, "requests/hub/logs: unknown fields must now be")

    def test_request_unknown_fields_schema_narrowed_breaks(self):
        old = copy.deepcopy(real())
        old["$defs"]["requests"]["hub/logs"]["additionalProperties"] = {"type": "number"}

        def change(d):
            d["requests"]["hub/logs"]["additionalProperties"] = {"type": "integer"}

        self.assertBreaks(change, "requests/hub/logs.*: takes ['integer'] now", old)
        # A complete request's (unknown fields refused) opening up is not.
        def opened(d):
            d["requests"]["network/permit_join"]["additionalProperties"] = {"type": "integer"}

        self.assertEqual(self.breaking(opened), [])

    def test_result_integer_to_number_breaks(self):
        def change(d):
            d["results"]["hub/info"]["properties"]["seq"]["type"] = "number"

        self.assertBreaks(change, "results/hub/info.seq: may now be ['number'], was ['integer']")

    def test_result_limit_or_pattern_loosened_breaks(self):
        def minimum(d):
            del d["results"]["hub/info"]["properties"]["seq"]["minimum"]

        def pattern(d):
            del d["results"]["hub/info"]["properties"]["api_version"]["pattern"]

        self.assertBreaks(minimum, "results/hub/info.seq: minimum 0 → none")
        self.assertBreaks(pattern, "results/hub/info.api_version: pattern")

    def test_alternatives_are_compared(self):
        # firmware/status: anyOf [firmware_slots, firmware_safeboot].
        def method(d):
            d["firmware_safeboot"]["properties"]["method"]["const"] = "updater"

        def required(d):
            d["firmware_slots"]["required"].remove("state")

        def state(d):
            d["firmware_slots"]["properties"]["state"]["enum"].append("flashing")

        self.assertBreaks(method, "results/firmware/status<anyOf 1>.method: new values ['updater']")
        self.assertBreaks(required, "results/firmware/status<anyOf 0>: state no longer always sent")
        self.assertBreaks(state, "results/firmware/status<anyOf 0>.state: new values ['flashing']")

    def test_alternatives_pair_by_their_constant(self):
        def swapped(d):
            d["results"]["firmware/status"]["anyOf"].reverse()

        self.assertEqual(self.breaking(swapped), [])

    def test_new_alternative_in_a_result_breaks(self):
        # network/topology: a job, the last map or null.
        def alternative(d):
            d["results"]["network/topology"]["anyOf"].append({"type": "object", "properties": {"x": {"type": "string"}}})

        def nested(d):
            d["topology"]["properties"]["nodes"]["items"]["properties"]["nwk"]["type"] = "string"

        self.assertBreaks(alternative, "results/network/topology: new alternative (anyOf 3)")
        self.assertBreaks(nested, "results/network/topology<anyOf 1>.nodes[].nwk: may now be ['string']")

    def test_dropped_alternative_in_a_request_breaks(self):
        old = schema()
        old["$defs"]["requests"]["devices/get"]["properties"]["device"] = {"anyOf": [{"type": "string"}, {"type": "integer"}]}
        new = copy.deepcopy(old)
        new["$defs"]["requests"]["devices/get"]["properties"]["device"]["anyOf"].pop()
        self.assertIn("requests/devices/get.device: alternative anyOf 1 refused now", api_schema.compat(old, new)[0])


class EnumTest(unittest.TestCase):
    def test_schema_enums_must_be_the_codes(self):
        s = real()
        ok = {"/$defs/device/properties/logical_type": ["coordinator", "router", "end_device", "unknown"]}
        self.assertEqual(api_schema.enum_problems(s, ok), [])
        missing = {"/$defs/device/properties/logical_type": ["coordinator", "router", "end_device", "unknown", "zed"]}
        self.assertIn("the code sends", api_schema.enum_problems(s, missing)[0])
        fewer = {"/$defs/device/properties/logical_type": ["coordinator", "router", "end_device"]}
        self.assertTrue(api_schema.enum_problems(s, fewer))
        self.assertIn("not in the schema", api_schema.enum_problems(s, {"/$defs/device/properties/nope": ["x"]})[0])

    def test_the_inventory_lists_the_codes_enums(self):
        enums = json.loads(api_schema.INVENTORY.read_text())["enums"]
        self.assertIn("/$defs/device/properties/logical_type", enums)
        self.assertIn("unknown", enums["/$defs/device/properties/logical_type"])
        self.assertEqual(api_schema.enum_problems(real(), enums), [])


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
