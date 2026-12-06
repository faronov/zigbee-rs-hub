import contextlib
import importlib.util
import io
from pathlib import Path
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


def run(g, tasks, reserve=1024):
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        rc = sc.check(g, tasks, reserve, sc.DEFAULT_EXCLUDE, 30)
    return rc, out.getvalue()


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
        rc, text = run(g, [("console", 1024, 0, "app::console")])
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

    def test_task_spec(self):
        self.assertEqual(sc.parse_task("main=8192:main_task"), ("main", 8192, None, "main_task"))
        self.assertEqual(sc.parse_task("hub-start=0x3000/512:a::b"), ("hub-start", 0x3000, 512, "a::b"))

    def test_std_failure_helpers_are_excluded_but_not_look_alikes(self):
        for n in ("core::slice::index::slice_end_index_len_fail", "std::sys::pal::unix::sync::mutex::Mutex::lock::fail",
                  "core::result::unwrap_failed", "alloc::alloc::handle_alloc_error", "std::panicking::begin_panic_handler"):
            self.assertTrue(sc.STD_FAILURE.match(n), n)
        for n in ("hub_ezsp::coord::worker::Worker<T,C>::send_failed", "zrh_espapp::cpanic::init",
                  "core::ptr::drop_in_place<hub_app::FailedThing>", "alloc::raw_vec::RawVecInner<A>::grow_amortized"):
            self.assertFalse(sc.STD_FAILURE.match(n), n)


if __name__ == "__main__":
    unittest.main()
