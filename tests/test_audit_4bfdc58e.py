import os
import random
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
import scripts.hyperv_campaign as hc


class T(unittest.TestCase):
    def test_negative_delay_refused(self):
        cfg = hc.Config(max_delay_ms=-1, seed=1)
        with self.assertRaises(hc.CampaignError):
            hc.Campaign(None, random.Random(1), lambda: 0.0, lambda s: None, cfg)


if __name__ == '__main__':
    unittest.main()
