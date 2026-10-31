import os
import unittest

from bsgo_offline.log_retention import prune_images
from test_trace import scratch_directory


def run(root, name, age, images=(("frames/observation-1.png", 100),)):
    folder = root / name
    for relative, size in (*images, ("status.json", 10), ("mining/threat.png", 50)):
        path = folder / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"x" * size)
    os.utime(folder, (age, age))
    return folder


class RetentionTests(unittest.TestCase):
    def test_older_runs_lose_their_images_but_keep_json_and_threat_pictures(self):
        with scratch_directory() as root:
            new = run(root, "manual-assist-new", 3000)
            mid = run(root, "manual-assist-mid", 2000, (("scan-001/frames/observation-1.png", 100),))
            old = run(root, "manual-assist-old", 1000, (("failed-recognition/observation-2.png", 100),
                                                         ("failed-recognition/observation-2.json", 5)))
            result = prune_images(root, keep_runs=2)
            self.assertEqual((result["deleted_files"], result["freed_bytes"], result["kept_bytes"]), (1, 100, 200))
            self.assertTrue((new / "frames/observation-1.png").exists())
            self.assertTrue((mid / "scan-001/frames/observation-1.png").exists())
            self.assertFalse((old / "failed-recognition/observation-2.png").exists())
            for kept in ("status.json", "mining/threat.png", "failed-recognition/observation-2.json"):
                self.assertTrue((old / kept).exists(), kept)

    def test_the_byte_budget_prunes_older_runs_but_never_the_newest(self):
        with scratch_directory() as root:
            new = run(root, "new", 3000, (("frames/a.png", 500),))
            old = run(root, "old", 1000, (("frames/a.png", 100),))
            result = prune_images(root, keep_runs=10, keep_bytes=300)
            self.assertTrue((new / "frames/a.png").exists(), "the newest run keeps its images over budget")
            self.assertFalse((old / "frames/a.png").exists())
            self.assertEqual(result["kept_bytes"], 500)

    def test_a_dry_run_deletes_nothing(self):
        with scratch_directory() as root:
            run(root, "new", 3000)
            old = run(root, "old", 1000)
            self.assertEqual(prune_images(root, keep_runs=1, dry_run=True)["deleted_files"], 1)
            self.assertTrue((old / "frames/observation-1.png").exists())

    def test_a_missing_runs_root_prunes_nothing(self):
        with scratch_directory() as root:
            self.assertEqual(prune_images(root / "absent")["runs"], 0)


if __name__ == "__main__":
    unittest.main()
