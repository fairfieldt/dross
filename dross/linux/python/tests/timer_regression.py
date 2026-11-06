import faulthandler, os, signal, sys, time, unittest
from test.test_signal import ItimerTest

work = '/root/regr'
os.makedirs(work, exist_ok=True)
os.environ['TMPDIR'] = work
os.chdir(work)
faulthandler.dump_traceback_later(30, repeat=False)

class RealTimerRegression(unittest.TestCase):
    def setUp(self):
        self.events = []
        self.previous = signal.signal(signal.SIGALRM, self.fired)
    def tearDown(self):
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, self.previous)
    def fired(self, number, frame):
        self.events.append(time.monotonic())
        if len(self.events) > 50:
            signal.setitimer(signal.ITIMER_REAL, 0)
            raise AssertionError('SIGALRM storm')
    def wait_for(self, count):
        deadline = time.monotonic() + 2
        while len(self.events) < count and time.monotonic() < deadline:
            time.sleep(.01)
        self.assertGreaterEqual(len(self.events), count)
    def test_periodic_then_cancel(self):
        signal.setitimer(signal.ITIMER_REAL, .025, .025)
        self.wait_for(4)
        signal.setitimer(signal.ITIMER_REAL, 0)
        stopped = len(self.events)
        time.sleep(.15)
        self.assertEqual(len(self.events), stopped)
        self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0., 0.))
    def test_cancel_before_expiry(self):
        for _ in range(8):
            signal.setitimer(signal.ITIMER_REAL, .5, .1)
            signal.setitimer(signal.ITIMER_REAL, 0)
        time.sleep(.2)
        self.assertEqual(self.events, [])
        self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0., 0.))
    def test_reset_periodic_to_one_shot(self):
        signal.setitimer(signal.ITIMER_REAL, .025, .025)
        self.wait_for(3)
        signal.setitimer(signal.ITIMER_REAL, .15)
        reset = len(self.events)
        time.sleep(.05)
        self.assertEqual(len(self.events), reset)
        self.wait_for(reset + 1)
        time.sleep(.1)
        self.assertEqual(len(self.events), reset + 1)
        self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0., 0.))

suite = unittest.TestSuite()
for method in ['test_itimer_exc', 'test_itimer_real', 'test_setitimer_tiny']:
    suite.addTest(ItimerTest(method))
suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(RealTimerRegression))
result = unittest.TextTestRunner(stream=sys.stdout, verbosity=2).run(suite)
faulthandler.cancel_dump_traceback_later()
print(f'timer-regression: {result.testsRun} run, {len(result.failures)} failed, {len(result.errors)} errors', flush=True)
raise SystemExit(0 if result.wasSuccessful() else 1)
