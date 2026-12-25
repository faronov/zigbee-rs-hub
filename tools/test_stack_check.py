import contextlib
import importlib.util
import io
from pathlib import Path
import struct
import tempfile
import unittest


spec = importlib.util.spec_from_file_location("stack_check", Path(__file__).with_name("stack-check.py"))
sc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sc)

# A made-up disassembly in objdump's form: the main task starts the hub
# (whose backend closure runs through a vtable), a thread's entry and a
# panic path hang off it.
DIS = """
Disassembly of section .flash.text:

400d0000 <main_task>:
400d0000:	004136        	entry	a1, 48
400d0003:	f3ada1        	l32r	a8, 400c0000 <_stext> (400d0100 <app::run>)
400d0006:	0008e0        	callx8	a8

400d0100 <app::run>:
400d0100:	004136        	entry	a1, 0x400
400d0103:	f3ada1        	l32r	a8, 400c0004 <_stext+0x4> (400d0200 <app::hub::start>)
400d0106:	0008e0        	callx8	a8
400d0109:	000005        	call8	400d0300 <app::console>
400d010c:	f3ada1        	l32r	a8, 400c0008 <_stext+0x8> (400d0500 <core::panicking::panic_fmt>)
400d010f:	f3ada1        	l32r	a8, 400c000c <_stext+0xc> (400d0600 <pthread_task_func>)
400d0112:	f3ada1        	l32r	a8, 400c0010 <_stext+0x10> (3ffb0000 <SOME_DATA>)

400d0200 <app::hub::start>:
400d0200:	004136        	entry	a1, 0xb00
400d0203:	2588      	l32i.n	a8, a5, 12
400d0205:	0008e0        	callx8	a8

400d0300 <app::console>:
400d0300:	004136        	entry	a1, 256
400d0303:	000005        	call8	400d0300 <app::console>

400d0400 <core::ops::function::FnOnce::call_once{{vtable.shim}}>:
400d0400:	004136        	entry	a1, 0xad0
400d0403:	f3ada1        	l32r	a8, 400c0014 <_stext+0x14> (400d0700 <hub_ezsp::host::EzspHost<T,C>::new>)
400d0406:	f3ada1        	l32r	a8, 400c0018 <_stext+0x18> (400d0800 <hub_coord::thread::spawn_boxed>)

400d0500 <core::panicking::panic_fmt>:
400d0500:	004136        	entry	a1, 0x4000

400d0600 <pthread_task_func>:
400d0600:	004136        	entry	a1, 0x4000

400d0700 <hub_ezsp::host::EzspHost<T,C>::new>:
400d0700:	004136        	entry	a1, 0x550

400d0800 <hub_coord::thread::spawn_boxed>:
400d0800:	004136        	entry	a1, 112

400d0900 <app::spawner>:
400d0900:	004136        	entry	a1, 64
400d0903:	f3ada1        	l32r	a10, 400c0020 <_stext+0x20> (400d0a00 <app::task_entry>)
400d0906:	000005        	call8	400d0b00 <xTaskCreatePinnedToCore>
400d0909:	f3ada1        	l32r	a8, 400c0024 <_stext+0x24> (400d0c00 <app::handler>)
400d090c:	0589      	s32i.n	a8, a5, 0
400d090e:	f3ada1        	l32r	a9, 400c0028 <_stext+0x28> (400d0d00 <app::helper>)
400d0911:	4a6192        	s32i	a9, a1, 0x128
400d0914:	000005        	call8	400d0b00 <xTaskCreatePinnedToCore>
400d0917:	4a2182        	l32i	a8, a1, 0x128
400d091a:	0008e0        	callx8	a8

400d0a00 <app::task_entry>:
400d0a00:	004136        	entry	a1, 0x2000

400d0b00 <xTaskCreatePinnedToCore>:
400d0b00:	004136        	entry	a1, 32

400d0c00 <app::handler>:
400d0c00:	004136        	entry	a1, 0x2000

400d0d00 <app::helper>:
400d0d00:	004136        	entry	a1, 48
"""


def run(g, tasks, reserve=1024, allow=()):
    """`allow`: (function, depth[, in[, alone]]) lines."""
    out = io.StringIO()
    lines = [(f, d, None, (w + (None,))[0], (w + (None, False))[1]) for f, d, *w in allow for w in [tuple(w)]]
    with contextlib.redirect_stdout(out):
        rc = sc.check(g, tasks, reserve, sc.DEFAULT_EXCLUDE, 30, lines)
    return rc, out.getvalue()


def graph(frames, edges):
    """A graph of named functions (`frames`: name -> frame) at addresses in
    the order given, with `edges` (caller, callee)."""
    g = sc.Graph()
    for i, (n, f) in enumerate(frames.items()):
        a = 0x400D0000 + 0x100 * i
        g.name[a], g.frame[a], g.callees[a], g.loads[a] = n, f, set(), set()
        g.by_name.setdefault(n, []).append(a)
    for c, t in edges:
        g.callees[g.find(c)[0]].add(g.find(t)[0])
    return g


class StackCheckTests(unittest.TestCase):
    def test_frames_and_edges_from_calls_and_literals(self):
        g = sc.Graph.parse(DIS.splitlines())
        run_ = g.find("app::run")[0]
        self.assertEqual(g.frame[run_], 0x400)
        names = {g.name[t] for t in g.callees[run_]}
        # Data literals are no edges; code literals and direct calls are.
        self.assertEqual(names, {"app::hub::start", "app::console", "core::panicking::panic_fmt", "pthread_task_func"})

    def test_a_function_only_passed_on_is_no_callee_one_called_from_a_frame_slot_is(self):
        g = sc.Graph.parse(DIS.splitlines())
        spawner = g.find("app::spawner")[0]
        # A task's entry (an argument), a handler stored into a struct: run
        # elsewhere; the helper went through a frame slot to a callx8.
        self.assertEqual({g.name[t] for t in g.callees[spawner]}, {"xTaskCreatePinnedToCore", "app::helper"})
        self.assertEqual({g.name[t] for t in g.loads[spawner]}, {"xTaskCreatePinnedToCore", "app::helper", "app::task_entry", "app::handler"})
        total, _ = g.worst(spawner, sc.DEFAULT_EXCLUDE)
        self.assertEqual(total, 64 + 48)

    def test_panic_paths_and_thread_entries_are_not_followed_recursion_counts_once(self):
        g = sc.Graph.parse(DIS.splitlines())
        total, path = g.worst(g.find("main_task")[0], sc.DEFAULT_EXCLUDE)
        self.assertEqual([g.name[a] for a in path], ["main_task", "app::run", "app::hub::start"])
        self.assertEqual(total, 48 + 0x400 + 0xB00)

    def test_a_call_through_a_vtable_is_added_with_dyn(self):
        g = sc.Graph.parse(DIS.splitlines())
        self.assertEqual(g.add_dyn("app::hub::start", "EzspHost<T,C>::new&spawn_boxed"), g.find("core::ops::function::FnOnce::call_once{{vtable.shim}}"))
        # A shim that does not load both is not added.
        self.assertEqual(g.add_dyn("app::hub::start", "EzspHost<T,C>::new&no_such_function"), [])
        rc, text = run(g, [("main", 8192, None, "main_task")])
        self.assertEqual(rc, 1)
        self.assertIn(f"main: worst path {48 + 0x400 + 0xB00 + 0xAD0 + 0x550} B, budget 7168 B", text)
        self.assertIn("TOO DEEP", text)

    def apply_dyn(self, g, dyn=(), dyn_if=()):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            rc = sc.apply_dyn(g, list(dyn), [list(x) for x in dyn_if])
        return rc, out.getvalue()

    def test_each_dyn_pattern_must_match_a_closure_of_its_own(self):
        g = sc.Graph.parse(DIS.splitlines())
        # One pattern matching does not cover another that matches nothing
        # (an image with two backends: a renamed one's path would be lost).
        rc, text = self.apply_dyn(g, ["app::hub::start=EzspHost<T,C>::new&spawn_boxed", "app::hub::start=RenamedHost::new&spawn_boxed"])
        self.assertEqual(rc, 2)
        self.assertIn("no closure loads RenamedHost::new&spawn_boxed", text)
        rc, text = self.apply_dyn(g, ["app::no_such_caller=EzspHost<T,C>::new"])
        self.assertEqual(rc, 2)
        self.assertIn("not in the ELF", text)

    def test_dyn_if_is_required_when_its_backend_is_in_the_image_and_skipped_otherwise(self):
        g = sc.Graph.parse(DIS.splitlines())
        rc, text = self.apply_dyn(g, dyn_if=[("hub_ezsp::host", "app::hub::start=EzspHost<T,C>::new&spawn_boxed"),
                                             ("hub_znp::", "app::hub::start=ZnpHost::new&spawn_boxed")])
        self.assertEqual(rc, 0, text)
        self.assertIn("not in this image", text)
        self.assertIn(g.find("core::ops::function::FnOnce::call_once{{vtable.shim}}")[0], g.callees[g.find("app::hub::start")[0]])
        # The backend is linked but its closure no longer matches: fail.
        rc, text = self.apply_dyn(sc.Graph.parse(DIS.splitlines()), dyn_if=[("hub_ezsp::host", "app::hub::start=EzspHost<T,C>::new&renamed_spawn")])
        self.assertEqual(rc, 2)
        self.assertIn("although the image has 'hub_ezsp::host'", text)
        # No condition holds at all (every backend renamed): fail too.
        rc, text = self.apply_dyn(sc.Graph.parse(DIS.splitlines()), dyn_if=[("hub_znp::", "app::hub::start=ZnpHost::new")])
        self.assertEqual(rc, 2)
        self.assertIn("none of the conditions holds", text)

    def test_within_budget_passes_and_a_missing_root_fails(self):
        g = sc.Graph.parse(DIS.splitlines())
        rc, text = run(g, [("console", 1024, 0, "app::console")], allow=[("app::console", 1)])
        self.assertEqual(rc, 0, text)
        self.assertIn("console: worst path 256 B, budget 1024 B", text)
        rc, text = run(g, [("start", 12288, None, "app::start_thread")])
        self.assertEqual(rc, 2)
        self.assertIn("not in the ELF", text)

    def test_data_past_a_functions_symbol_size_is_no_code(self):
        # objdump decodes the data after a function (a table of constants,
        # no symbol of its own) as instructions under that function; one
        # of them a call landing exactly on another function.
        dis = """
400d0000 <hub_ncp::driver::Client::call>:
400d0000:	004136        	entry	a1, 112
400d0003:	000005        	call8	400d0100 <hub_ncp::driver::Client::call_raw>
400d0006:	f01d      	retw.n
400d0010:	555555        	call4	400d0200 <zrh_gateway::hub::start_thread>

400d0100 <hub_ncp::driver::Client::call_raw>:
400d0100:	004136        	entry	a1, 64

400d0200 <zrh_gateway::hub::start_thread>:
400d0200:	19e136        	entry	a1, 0xcf0
""".splitlines()
        syms = [
            "400d0000 l     F .flash.text\t00000008 _ZN7hub_ncp6driver6Client4call17h0000000000000000E",
            "400d0100 l     F .flash.text\t00000003 _ZN7hub_ncp6driver6Client8call_raw17h0000000000000000E",
            "400d0200 l     F .flash.text\t00000000 asm_without_size",
            "3ffb0000 g     O .dram0.data\t00000010 SOME_DATA",
        ]
        sizes = sc.symbol_sizes(syms)
        self.assertEqual(sizes, {0x400D0000: 8, 0x400D0100: 3})
        call = 0x400D0000
        self.assertEqual({sc.Graph.parse(dis, sizes).name[t] for t in sc.Graph.parse(dis, sizes).callees[call]},
                         {"hub_ncp::driver::Client::call_raw"})
        # Without the sizes (or with a size of 0: unknown) every line counts.
        self.assertIn(0x400D0200, sc.Graph.parse(dis).callees[call])

    def test_an_l32r_into_the_stack_pointer_is_no_call(self):
        # Bytes after a `retw` that objdump decodes out of step: an `l32r a1`
        # whose PC-relative literal happens to hold a sort's address (CI's
        # gateway build: lwip_recvfrom -> driftsort_main, 4 KiB).
        dis = """
400d0000 <lwip_recvfrom>:
400d0000:	004136        	entry	a1, 64
400d0003:	000090        	retw
400d0006:	220000        	orb	b0, b0, b0
400d0009:	401211        	l32r	a1, 400c0000 <_stext> (400d0100 <core::slice::sort::stable::driftsort_main>)
400d000c:	f3ada1        	l32r	a8, 400c0004 <_stext+0x4> (400d0200 <netconn_recv>)

400d0100 <core::slice::sort::stable::driftsort_main>:
400d0100:	818136        	entry	a1, 0x1030

400d0200 <netconn_recv>:
400d0200:	004136        	entry	a1, 32
""".splitlines()
        g = sc.Graph.parse(dis)
        self.assertEqual({g.name[t] for t in g.callees[0x400D0000]}, {"netconn_recv"})

    # As generic_entities in a zrh-lite: a8 = the upper half of the f64 5.0, into the frame; end_request is at that
    # address. Then an address into the frame.
    NUMBER = """
40130000 <hub_devices::generic::generic_entities>:
40130000:	004136        	entry	a1, 64
40130003:	889a81        	l32r	a8, 40120000 <_stext> (40140000 <hub_devices::hub::control::Hub<T>::end_request>)
40130006:	a96182        	s32i	a8, a1, 0x2a4
40130009:	889a81        	l32r	a8, 40120004 <_stext+0x4> (40150000 <hub_devices::generic::limit>)
4013000c:	a96182        	s32i	a8, a1, 0x2a8

40140000 <hub_devices::hub::control::Hub<T>::end_request>:
40140000:	004136        	entry	a1, 240

40150000 <hub_devices::generic::limit>:
40150000:	004136        	entry	a1, 32
""".splitlines()

    def test_a_number_that_equals_a_functions_address_is_no_call(self):
        caller = 0x40130000
        callees = lambda relocated: {g.name[t] for g in [sc.Graph.parse(self.NUMBER, None, relocated)] for t in g.callees[caller] | g.loads[caller]}
        self.assertEqual(callees({0x40120004}), {"hub_devices::generic::limit"})
        # Not known which is which: both count.
        self.assertEqual(callees(None), {"hub_devices::generic::limit", "hub_devices::hub::control::Hub<T>::end_request"})

    def test_a_called_word_without_a_relocation_is_an_error(self):
        called = self.NUMBER[:4] + ["40130006:\t0008e0        \tcallx8\ta8"] + self.NUMBER[5:]
        with self.assertRaisesRegex(sc.NoRelocation, "generic_entities calls what this loads, but the ELF has no relocation at 0x40120000"):
            sc.Graph.parse(called, None, {0x40120004})
        g = sc.Graph.parse(called, None, {0x40120000, 0x40120004})
        self.assertIn(0x40140000, g.callees[0x40130000])

    @staticmethod
    def elf(*relas):
        """An ELF file of a loaded section (1), another one (2) and `relas`: (section it is for, [(place, type)])."""
        body, headers = b"", [(0,) * 10, (0, 1, 6, 0x40120000, 0, 0, 0, 0, 4, 0), (0, 1, 0, 0, 0, 0, 0, 0, 1, 0)]
        for section, places in relas:
            data = b"".join(struct.pack("<IIi", place, 7 << 8 | what, 0) for place, what in places)
            headers.append((0, 4, 0, 0, 52 + len(body), len(data), 0, section, 4, 12))
            body += data
        head = b"\x7fELF\1\1\1".ljust(16, b"\0") + struct.pack("<HHIIIIIHHHHHH", 2, 94, 1, 0, 0, 52 + len(body), 0, 52, 32, 0, 40, len(headers), 0)
        return head + body + b"".join(struct.pack("<10I", *h) for h in headers)

    def test_the_addresses_are_the_linkers_relocations_of_loaded_sections(self):
        # Type 1: the word is a symbol's address; the others are parts of instructions, or were relaxed away (0).
        # The debug information's are no words of the image.
        elf = self.elf((1, [(0x40120004, 1), (0x40120008, 20), (0x4012000C, 0)]), (2, [(0x40120010, 1)]))
        self.assertEqual(sc.relocations(elf), {0x40120004})

    def test_an_elf_without_relocations_is_refused(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parent) as d:
            path = Path(d, "plain.elf")
            path.write_bytes(self.elf())
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(sc.main(["no-objdump", str(path), "--task", "main=8192:main_task"]), 2)
            self.assertIn("link it with --emit-relocs", out.getvalue())

    def test_code_after_alignment_fill_is_decoded_again_from_its_branch_target(self):
        # As httpd_sess_process in a gateway image: the fill after `retw.n`
        # (1 byte) decodes with the branch target's first bytes, the rest
        # out of step until 400d0010: a garbage `l32r`, no call of
        # httpd_req_new.
        f = """
400d0000 <httpd_sess_process>:
400d0000:\t004136        \tentry\ta1, 32
400d0003:\t488c      \tbeqz.n\ta8, 400d0008 <httpd_sess_process+0x8>
400d0005:\tf01d      \tretw.n
400d0007:\t300000        \txor\ta0, a0, a0
400d000a:\tf3ada1        \tl32r\ta8, 400c0000 <_stext> (400d0100 <garbage>)
400d000d:\t0008e0        \tcallx8\ta8
400d0010:\tff98e5        \tcall8\t400d0200 <httpd_req_delete>
""".splitlines()
        again = """
400d0008 <httpd_sess_process+0x8>:
400d0008:\t0000e5        \tcall8\t400d0300 <httpd_req_new>
400d000b:\t0a2d00        \tmov\ta2, a10
400d000e:\t0a2d      \tmov.n\ta2, a10
400d0010:\tff98e5        \tcall8\t400d0200 <httpd_req_delete>
""".splitlines()
        asked = []

        def decode(start, stop):
            asked.append((start, stop))
            return again

        stats = {}
        fixed = sc.resync(f, {0x400D0000: 0x13}, decode, stats)
        self.assertEqual((asked, stats), ([(0x400D0008, 0x400D0013)], {"functions": 1, "targets": 1}))
        self.assertEqual([line.split(":")[0].strip() for line in fixed[1:]],
                         ["400d0000", "400d0003", "400d0005", "400d0008", "400d000b", "400d000e", "400d0010"])
        text = "\n".join(fixed)
        self.assertIn("<httpd_req_new>", text)
        self.assertNotIn("<garbage>", text)
        # A target not right after a stop (inside garbage, or data), or after
        # bytes that are no fill, is left: decoding again from it could
        # override a correct decoding.
        asked.clear()
        far = [line for line in f if "retw.n" not in line]
        self.assertEqual(sc.resync(far, {0x400D0000: 0x13}, decode), [line for line in far if line.strip()])
        code = [line.replace("300000        \txor", "300001        \txor") for line in f]
        self.assertEqual(sc.resync(code, {0x400D0000: 0x13}, decode), [line for line in code if line.strip()])
        self.assertEqual(asked, [])

    def test_fill_printed_as_a_byte_of_its_own_is_fill_too(self):
        # As mbedtls_base64_encode in an S3 image (ESP-IDF v5.5.6): after `j`,
        # objdump prints the first zero byte as `.byte 00` and decodes the
        # next one with the branch target's first bytes; the garbage `l32r`
        # loads a literal that is the address of httpd_thread.
        f = """
400d0000 <mbedtls_base64_encode>:
400d0000:\t004136        \tentry\ta1, 32
400d0003:\t488c      \tbeqz.n\ta8, 400d0008 <mbedtls_base64_encode+0x8>
400d0005:\tfffcc6        \tj\t400d0003 <mbedtls_base64_encode+0x3>
400d0008:\t00          \t.byte\t00
400d0009:\t089200        \tlsx\tf9, a2, a0
400d000c:\t085241        \tl32r\ta4, 400c0000 <_stext> (400d0100 <httpd_thread>)
400d000f:\tfff325        \tcall8\t400d0200 <mbedtls_ct_base64_enc_char>
""".splitlines()
        again = """
400d000a <mbedtls_base64_encode+0xa>:
400d000a:\t0a2d00        \tmov\ta2, a10
400d000d:\t2a0c      \tmovi.n\ta10, 2
400d000f:\tfff325        \tcall8\t400d0200 <mbedtls_ct_base64_enc_char>
""".splitlines()
        f[3] = f[3].replace("400d0008 <mbedtls_base64_encode+0x8>", "400d000a <mbedtls_base64_encode+0xa>")
        fixed = sc.resync(f, {0x400D0000: 0x12}, lambda start, stop: again)
        text = "\n".join(fixed)
        self.assertNotIn("<httpd_thread>", text)
        self.assertEqual([line.split(":")[0].strip() for line in fixed[1:]],
                         ["400d0000", "400d0003", "400d0005", "400d000a", "400d000d", "400d000f"])
        # A nonzero byte printed on its own is no fill.
        data = [line.replace("00          \t.byte\t00", "01          \t.byte\t01") for line in f]
        self.assertEqual(sc.resync(data, {0x400D0000: 0x12}, lambda start, stop: again), [line for line in data if line.strip()])

    def test_an_edge_adds_the_calls_through_a_trait_object_and_must_match(self):
        g = sc.Graph.parse(DIS.splitlines())
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.apply_edges(g, ["app::hub::start=EzspHost<T,C>::new"]), 0)
            self.assertEqual(sc.apply_edges(g, ["app::hub::start=RenamedImpl::request"]), 2)
            self.assertEqual(sc.apply_edges(g, ["app::no_such_caller=EzspHost<T,C>::new"]), 2)
        self.assertIn(g.find("hub_ezsp::host::EzspHost<T,C>::new")[0], g.callees[g.find("app::hub::start")[0]])
        self.assertIn("no function matches", out.getvalue())
        self.assertIn("caller not in the ELF", out.getvalue())

    def test_task_if_is_checked_when_its_backend_is_in_the_image_and_skipped_otherwise(self):
        g = sc.Graph.parse(DIS.splitlines())
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            tasks = sc.conditional_tasks(g, [("hub_ezsp::host", sc.parse_task("ezsp-worker=1024:app::console")),
                                             ("hub_znp::", sc.parse_task("znp-worker=1024:app::znp_worker"))])
        self.assertEqual(tasks, [("ezsp-worker", 1024, None, "app::console")])
        self.assertIn("znp-worker: not in this image", out.getvalue())
        # Its backend linked, its root gone (inlined, renamed): fail.
        rc, text = run(g, sc.conditional_tasks(g, [("hub_ezsp::host", sc.parse_task("ezsp-worker=1024:app::worker"))]))
        self.assertEqual(rc, 2)
        self.assertIn("not in the ELF", text)

    def test_a_recursion_counts_every_simple_path_whatever_the_order_calls_are_tried_in(self):
        # r calls a and b, which call each other; b also calls x. Cached
        # while b was on the path, a once came out as 10 B instead of
        # a -> b -> x, depending on which of them was tried first.
        frames = {"r": 1, "a": 10, "b": 20, "x": 100}
        edges = [("r", "a"), ("r", "b"), ("a", "b"), ("b", "a"), ("b", "x")]
        for order in (edges, [edges[1], edges[0]] + edges[2:]):
            g = graph(frames, order)
            total, path = g.worst(g.find("r")[0], ())
            self.assertEqual((total, [g.name[a] for a in path]), (131, ["r", "a", "b", "x"]))

    def test_a_recursion_needs_a_stated_depth_and_its_cycles_count_by_it(self):
        # a -> b -> a (a 30 B cycle), b -> x.
        g = graph({"r": 1, "a": 10, "b": 20, "x": 100}, [("r", "a"), ("a", "b"), ("b", "a"), ("b", "x")])
        rc, text = run(g, [("t", 4096, 0, "r")])
        self.assertEqual(rc, 1)
        self.assertIn("UNBOUNDED RECURSION", text)
        self.assertIn("recursion with no stated depth (cycle up to 30 B): a / b", text)
        # b active 4 times at once: 4 cycles through it besides a simple
        # path (entered at a, the walk may leave from a again).
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("b", 4)])
        self.assertEqual(rc, 0, text)
        self.assertIn(f"t: worst path {1 + 10 + 20 + 100 + 4 * 30} B", text)
        # A line names a function exactly: a part of its name names none.
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("b ", 4), ("", 4)])
        self.assertIn("UNBOUNDED RECURSION", text)
        # A line for one task only; another task's recursion stays unbounded.
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            rc = sc.check(g, [("u", 4096, 0, "r")], 1024, sc.DEFAULT_EXCLUDE, 30, [("b", 4, {"t"}, None, False)])
        self.assertEqual(rc, 1, out.getvalue())

    def test_a_function_calling_itself_counts_its_depth_less_one(self):
        g = graph({"r": 1, "s": 40}, [("r", "s"), ("s", "s")])
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("s", 5)])
        self.assertEqual(rc, 0, text)
        self.assertIn(f"t: worst path {1 + 5 * 40} B", text)

    def test_every_cycle_must_pass_through_a_named_function(self):
        # a -> b -> a, and a new cycle a -> c -> a that b's line does not
        # account for: it must not inherit b's depth.
        g = graph({"r": 1, "a": 10, "b": 20, "c": 500}, [("r", "a"), ("a", "b"), ("b", "a"), ("a", "c"), ("c", "a")])
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("b", 2)])
        self.assertEqual(rc, 1)
        self.assertIn("a cycle through none of the functions its lines name: a -> c", text)
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("a", 2)])
        self.assertEqual(rc, 0, text)
        self.assertIn(f"t: worst path {1 + 10 + 500 + 2 * 510} B", text)

    def test_lines_count_their_cycles_in_order(self):
        # v -> m -> s -> v (nesting, 70 B), s -> s (a tree's own levels,
        # 40 B): v's line takes the cycles through v, s's those left, its
        # calls to itself: depth less one.
        g = graph({"r": 1, "v": 10, "m": 20, "s": 40}, [("r", "v"), ("v", "m"), ("m", "s"), ("s", "v"), ("s", "s")])
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("v", 3), ("s", 5, "v")])
        self.assertEqual(rc, 0, text)
        self.assertIn(f"t: worst path {1 + 70 + 3 * 70 + 4 * 40} B", text)
        # Without v's line the cycle through v and s counts for s.
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("s", 5)])
        self.assertIn(f"t: worst path {1 + 70 + 5 * 70} B", text)

    def test_in_and_alone_narrow_a_line_for_a_generic_functions_name(self):
        # Two recursions with a function of the same name ("g::f", generic):
        # f alone (calls itself) and f inside a -> f -> a.
        g = graph({"r": 1, "g::f": 8, "a": 30, "g::f ": 8}, [])
        f1, f2 = g.find("g::f")[0], g.find("g::f ")[0]
        g.name[f2] = "g::f"
        g.by_name["g::f"].append(f2)
        for c, t in [(g.find("r")[0], f1), (f1, f1), (g.find("r")[0], g.find("a")[0]), (g.find("a")[0], f2), (f2, g.find("a")[0])]:
            g.callees[c].add(t)
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("g::f", 3, None, True)])
        self.assertIn("UNBOUNDED RECURSION", text)
        self.assertIn("a / g::f", text)
        rc, text = run(g, [("t", 4096, 0, "r")], allow=[("g::f", 3, None, True), ("g::f", 2, "a")])
        self.assertEqual(rc, 0, text)
        self.assertIn(f"t: worst path {1 + 38 + 2 * 38} B", text)

    def test_recursion_file(self):
        import tempfile

        with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False) as f:
            f.write("# why\n\n2 a::b\n20 <x as y>::clone @hub-app\n39 <m as c>::clone::clone_subtree in=<x as y>::clone @hub-app,main\n"
                    "4 <m as c>::clone::clone_subtree alone\n")
        self.assertEqual(
            sc.load_recursions(f.name),
            [("a::b", 2, None, None, False), ("<x as y>::clone", 20, {"hub-app"}, None, False),
             ("<m as c>::clone::clone_subtree", 39, {"hub-app", "main"}, "<x as y>::clone", False),
             ("<m as c>::clone::clone_subtree", 4, None, None, True)],
        )
        Path(f.name).unlink()

    def test_edge_file_and_a_c_functions_clone_as_caller(self):
        import tempfile

        g = graph({"httpd_send_all$isra$0": 32, "httpd_default_send": 48}, [])
        with tempfile.NamedTemporaryFile("w", suffix=".txt", delete=False) as f:
            f.write("# why\n\nhttpd_send_all=httpd_default_send\n")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.apply_edges(g, sc.load_edges(f.name)), 0)
        Path(f.name).unlink()
        self.assertEqual(g.callees[g.find("httpd_send_all$isra$0")[0]], set(g.find("httpd_default_send")))

    def test_a_call_never_made_is_left_out_and_must_be_there(self):
        g = graph({"a": 32, "b": 48, "log": 96, "logger": 16}, [("a", "b"), ("a", "log"), ("a", "logger"), ("b", "log")])
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.apply_edges(g, ["a=-log"]), 0)
            self.assertEqual(sc.apply_edges(g, ["a=-log"]), 2)
            self.assertEqual(sc.apply_edges(g, ["gone=-log"]), 2)
        # That call only: `log` stays the other callers', `logger` stays.
        self.assertEqual({g.name[t] for t in g.callees[g.find("a")[0]]}, {"b", "logger"})
        self.assertEqual({g.name[t] for t in g.callees[g.find("b")[0]]}, {"log"})

    def test_task_spec(self):
        self.assertEqual(sc.parse_task("main=8192:main_task"), ("main", 8192, None, "main_task"))
        self.assertEqual(sc.parse_task("hub-start=0x3000/512:a::b"), ("hub-start", 0x3000, 512, "a::b"))

    def test_std_failure_helpers_are_excluded_but_not_look_alikes(self):
        for n in ("core::slice::index::slice_end_index_len_fail", "std::sys::pal::unix::sync::mutex::Mutex::lock::fail",
                  "core::result::unwrap_failed", "alloc::alloc::handle_alloc_error", "std::panicking::begin_panic_handler"):
            self.assertTrue(sc.STD_FAILURE.match(n), n)
        for n in ("hub_ezsp::coord::worker::Worker<T,C>::send_failed", "zrh_espapp::cpanic::init",
                  "core::ptr::drop_glue<hub_app::FailedThing>", "alloc::raw_vec::RawVecInner<A>::grow_amortized"):
            self.assertFalse(sc.STD_FAILURE.match(n), n)


if __name__ == "__main__":
    unittest.main()


class StackGateInputsTests(unittest.TestCase):
    """tools/check-gateway-stacks.sh and tools/check-hub-stacks.sh take the resource profiles' stacks from
    boards/generated/resources.json (tools/boardc writes it from hub-core's Resources; RFC 0001 PR 8), not from
    a regex over crates/hub-core/src/resources.rs."""

    ROOT = Path(__file__).resolve().parent.parent

    def gate(self, script, *profile):
        """The stack-check.py arguments `script` passes, with a stand-in nm (the ZRHP host core linked) and a
        stand-in stack-check.py."""
        import json
        import shutil
        import subprocess
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            shutil.copytree(self.ROOT / "tools", tmp / "tools")
            (tmp / "tools/stack-check.py").write_text("import sys\nprint(' '.join(sys.argv[3:]))\n")
            for d in ("crates/hub-ncp", "crates/hub-ezsp", "firmware/gateway", "firmware/hub", "firmware/bridge",
                      "boards/generated"):
                shutil.copytree(self.ROOT / d, tmp / d, ignore=shutil.ignore_patterns("target"))
            nm = tmp / "fake-nm"
            nm.write_text("#!/bin/sh\necho '00000000 T hub_ncp::driver::link_thread'\n")
            nm.chmod(0o755)
            out = subprocess.run(["bash", str(tmp / "tools" / script), str(tmp / "fake-objdump"), "/dev/null", *profile],
                                 capture_output=True, text=True)
            self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
            profiles = {p["name"]: p for p in json.loads((self.ROOT / "boards/generated/resources.json").read_text())["profiles"]}
            return out.stdout.splitlines()[-1], profiles

    def test_the_gateway_gate_checks_each_profiles_stacks(self):
        for profile in ("psram", "no-psram", "lite"):
            with self.subTest(profile=profile):
                args, profiles = self.gate("check-gateway-stacks.sh", profile)
                p = profiles[profile]
                self.assertIn(f"--task hub-app={p['app_stack']}/4096:hub_app::app::app_thread", args)
                self.assertIn(f"--task httpd={p['http_stack']}:httpd_thread", args)
                self.assertIn(f"--task zrhp-link={p['zrhp_driver_stack']}:hub_ncp::driver::link_thread", args)
                self.assertIn(f"--task hub-lifecycle={p['zrhp_lifecycle_stack']}/", args)

    def test_the_hub_gate_checks_the_psram_profiles_stacks(self):
        args, profiles = self.gate("check-hub-stacks.sh")
        p = profiles["psram"]
        self.assertIn(f"--task httpd={p['http_stack']}:httpd_thread", args)
        self.assertIn(f"--task zrhp-link={p['zrhp_driver_stack']}:hub_ncp::driver::link_thread", args)

    def test_no_gate_reads_resources_rs(self):
        for script in ("check-gateway-stacks.sh", "check-hub-stacks.sh"):
            src = (self.ROOT / "tools" / script).read_text()
            self.assertNotIn("Resources = Resources", src)
            self.assertNotIn('"$here/../crates/hub-core/src/resources.rs"', src)
