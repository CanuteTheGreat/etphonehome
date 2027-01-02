"""Drive the unmodified GUI inside a private Xvfb display."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time



OUT = Path("pictures")
OUT.mkdir(exist_ok=True)


def fixture(dark, count):
    config = f"""[gui]
dark_mode = {str(dark).lower()}
[[profiles]]
name = "Demo phone"
type = "wifi"
host = "192.0.2.10"
port = 8888
description = "Example profile"
[profiles.filter]
enabled = true
mode = "blacklist"
log_blocked = true
"""
    for i in range(count):
        padding = "x" * 8050 if count == 16 and 4 <= i < 12 else ""
        config += f"""
[[profiles.filter.rules]]
id = "example-{i:03}{padding}"
enabled = true
action = "block"
protocol = "tcp"
dest_ip = "198.51.100.0/24"
dest_port = "{8000+i}"
description = "Example {i+1}"
"""
    return config


def x(*args):
    return sp.check_output(["xdotool", *map(str, args)], text=True, timeout=10).strip()


def click(a, b):
    x("mousemove", a, b, "click", 1)
    time.sleep(.25)


def bottom(steps=22):
    x("mousemove", 415, 350, "click", "--repeat", steps, "--delay", 18, 5)
    time.sleep(.35)


def run(width, height, dark, count, directory, seen):
    import tomllib
    from PIL import ImageGrab, ImageChops
    config = Path(directory) / "profile.toml"
    config.write_text(fixture(dark, count))
    proc = sp.Popen([os.getenv("GUI", "etphonehome-gui")], env=dict(
        os.environ, HOME=directory, ETPHONEHOME_CONFIG=str(config), ICED_BACKEND="tiny-skia", ETPH_LOG="warn"))


    def snap(name):
        x("mousemove", 1, 1)
        time.sleep(.4)
        assert proc.poll() is None
        image = ImageGrab.grab(bbox=(0, 0, width, height), xdisplay=os.environ["DISPLAY"])
        image.save(OUT / f"{'dark' if dark else 'light'}-{width}-{name}.png")
        body = image.crop((200, 20, width-20, height-20)).convert("L")
        assert (body.getpixel((0, 0)) < 128) == dark, (name, "theme")
        assert len(set(body.getdata())) > 30, name
        assert image.size == (width, height)
        if name == "main":
            # A partial repaint once erased the top half of the picker value.
            for top in (105, 112):
                band = image.crop((290, top, 395, top+5)).convert("L")
                low, high = band.getextrema()
                assert high - low > 90, "Missing part of the selected profile"
        if name.startswith("filter-"):
            # A footer alone must never pass as a filter screenshot.
            rules = image.crop((205, height-310, width-40, height-100)).convert("L")
            assert len(set(rules.getdata())) > 30, name
        assert all(ImageChops.difference(body, prev).getbbox() for prev in seen), name
        seen.append(body)
        return image

    try:
        win = x("search", "--sync", "--onlyvisible", "--pid", proc.pid, "--name", "^ET Phone Home$").splitlines()[-1]
        x("windowmove", win, 0, 0, "windowsize", win, width, height, "windowfocus", win)
        time.sleep(.8)
        geometry = x("getwindowgeometry", "--shell", win).splitlines()
        assert f"WIDTH={width}" in geometry and f"HEIGHT={height}" in geometry, geometry
        if not count:
            snap("main")
            click(85, 165)
            snap("logs")
            click(85, 210)
            snap("settings")
            bottom()
            snap("about")
        click(85, 120)
        if not count:
            snap("profiles")
        click(width-139, 146)
        if not count:
            snap("editor")
        bottom(65 if count == 16 else 22)
        valid = snap({0: "filter-empty", 3: "filter-three", 16: "filter-limit"}[count])
        if count != 3:
            return

        # Change the last destination port with actual X keyboard events.
        click(width - 130, height - 168)
        x("key", "ctrl+a")
        x("type", "99999")
        time.sleep(.4)
        bottom()
        broken = snap("filter-broken")
        # Check the button's fill, not just a rejected submit in update().
        save = (205, height - 53)
        assert valid.getpixel(save) != broken.getpixel(save), "Save still looks active"
        original = config.read_bytes()
        click(225, height - 41)
        assert config.read_bytes() == original
        # Cancel and reopen the three original rules.
        click(305, height - 41)
        click(width - 139, 146)
        bottom()
        click(250, height - 124)  # Add rule
        bottom()

        def toggle_pixels():
            x("mousemove", 1, 1)
            time.sleep(.25)
            return ImageGrab.grab(bbox=(260, height-278, 297, height-257),
                                  xdisplay=os.environ["DISPLAY"]).tobytes()

        off = toggle_pixels()
        click(280, height - 268)  # Enable the new rule
        assert toggle_pixels() != off, "New rule did not switch on"
        click(450, height - 268)  # Move it up
        click(280, height - 416)  # Switch it off in its new position
        click(225, height - 41)
        for _ in range(50):
            if config.read_bytes() != original:
                break
            time.sleep(.1)
        rules = tomllib.loads(config.read_text())["profiles"][0]["filter"]["rules"]
        assert [(r["id"], r["enabled"]) for r in rules] == [
            ("example-000", True), ("example-001", True), ("", False), ("example-002", True)
        ], rules
        print("Verified real window edits", width, dark, flush=True)
    finally:
        proc.terminate()
        proc.wait(timeout=5)


if __name__ == "__main__":
    if sys.argv[1:] == ["--native-fixtures"]:
        for theme in ["light", "dark"]:
            for case, count in [("empty", 0), ("three", 3), ("broken", 3), ("limit", 16)]:
                data = fixture(theme == "dark", count)
                if case == "broken":
                    data = data.replace('dest_port = "8002"', 'dest_port = "99999"')
                Path(f"dist/{theme}-{case}.toml").write_text(data)
    else:
        with tempfile.TemporaryDirectory() as directory:
            for width, height in [(800, 600), (1280, 800)]:
                for dark in [False, True]:
                    seen = []
                    for count in [0, 3, 16]:
                        run(width, height, dark, count, directory, seen)
