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
    time.sleep(.6)


SIZE = (800, 600)


def bottom(steps=22):
    """Scroll the page to its end. A busy machine drops wheel events, so keep going until the
    picture stops changing (a blinking caret changes a few pixels, a scroll changes thousands)."""
    from PIL import ImageGrab, ImageChops
    width, height = SIZE
    previous = None
    for _ in range(30):
        x("mousemove", 415, 350, "click", "--repeat", steps, "--delay", 18, 5)
        time.sleep(.4)
        now = ImageGrab.grab(bbox=(200, 0, width - 30, height), xdisplay=os.environ["DISPLAY"])
        if previous is not None:
            changed = sum(1 for p in ImageChops.difference(now, previous).convert("L").getdata() if p)
            if changed < 400:
                return
        previous = now
    raise AssertionError("page never stopped scrolling")


def luminance(rgb):
    def lin(c):
        c /= 255
        return c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4
    r, g, b = map(lin, rgb[:3])
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def contrast(image, box):
    """WCAG contrast between the commonest colour (the fill) and the colour farthest from it (the text)."""
    from collections import Counter
    pixels = list(image.crop(box).convert("RGB").getdata())
    fill = Counter(pixels).most_common(1)[0][0]
    ink = max(pixels, key=lambda p: sum((a - b) ** 2 for a, b in zip(p, fill)))
    hi, lo = sorted([luminance(fill), luminance(ink)], reverse=True)
    return (hi + 0.05) / (lo + 0.05)


def reddish(image, box):
    return sum(1 for r, g, b in image.crop(box).convert("RGB").getdata() if r > 150 and g < 100 and b < 100)


def run(width, height, dark, count, directory, seen):
    import tomllib
    from PIL import ImageGrab, ImageChops
    global SIZE
    SIZE = (width, height)
    config = Path(directory) / "profile.toml"
    config.write_text(fixture(dark, count))
    proc = sp.Popen([os.getenv("GUI", "etphonehome-gui")], env=dict(
        os.environ, HOME=directory, ETPHONEHOME_CONFIG=str(config), ICED_BACKEND="tiny-skia", ETPH_LOG="warn"))


    def refresh():
        x("windowsize", win, width - 1, height)
        time.sleep(.3)
        x("windowsize", win, width, height)
        time.sleep(.3)

    def snap(name, redraw=True):
        # After a scroll the software renderer can leave a stale copy of a drop-down's text
        # (seen once, below the list); a size change makes it redraw the whole window.
        if redraw:
            refresh()
        x("mousemove", 1, 1)
        time.sleep(.5)
        assert proc.poll() is None
        image = ImageGrab.grab(bbox=(0, 0, width, height), xdisplay=os.environ["DISPLAY"])
        image.save(OUT / f"{'dark' if dark else 'light'}-{width}-{name}.png")
        body = image.crop((200, 20, width-20, height-20)).convert("L")
        assert (body.getpixel((0, 0)) < 128) == dark, (name, "theme")
        assert len(set(body.getdata())) > 30, name
        assert image.size == (width, height)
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
            main = snap("main")
            # The menu entries that are not the open page must read as usable, not switched off.
            for label, top in [("Logs", 150), ("Settings", 196)]:
                ratio = contrast(main, (18, top + 4, 162, top + 34))
                assert ratio >= 4.5, (label, "side menu contrast", round(ratio, 2))
            click(85, 165)
            snap("logs")
            click(85, 210)
            snap("settings")
            bottom()
            snap("about")
            # The raw config names are behind a switch: off first, on in the next picture.
            x("mousemove", 500, 300, "click", "--repeat", 30, "--delay", 10, 4)
            time.sleep(.3)
            x("mousemove", 1, 1)
            time.sleep(.3)
            off = ImageGrab.grab(bbox=(0, 0, width, height), xdisplay=os.environ["DISPLAY"])
            click(226, 86)
            names = snap("settings-names")
            assert ImageChops.difference(off, names).getbbox(), "switch changed nothing"
            click(226, 86)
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

        def grab(box):
            x("mousemove", 1, 1)
            time.sleep(.25)
            return ImageGrab.grab(bbox=box, xdisplay=os.environ["DISPLAY"])

        # Change the last destination port with actual X keyboard events. A slow machine can
        # swallow the first attempt, so look at the window and try again.
        for _ in range(3):
            click(width - 60, height - 176)
            x("key", "ctrl+a")
            x("type", "99999")
            time.sleep(.6)
            bottom()
            if reddish(grab((0, 0, width, height)), (205, height - 260, width - 40, height - 110)) > 40:
                break
        broken = snap("filter-broken")
        # Check the button's fill, not just a rejected submit in update().
        save = (205, height - 53)
        assert valid.getpixel(save) != broken.getpixel(save), "Save still looks active"
        # The error is in the error colour and stands next to the field, not only in the footer.
        assert reddish(broken, (205, height - 260, width - 40, height - 110)) > 40, "no red error by the field"
        original = config.read_bytes()
        click(225, height - 41)
        assert config.read_bytes() == original
        # Cancel and reopen the three original rules.
        click(305, height - 41)
        click(width - 139, 146)
        bottom()
        click(250, height - 124)  # Add rule
        bottom()

        header = height - 307  # the new (last) rule's first line
        def flip(y):
            """Click the switch of the rule whose first line is at y; a lost click is tried again."""
            box = (286, y - 10, 320, y + 10)
            was = grab(box).tobytes()
            for _ in range(3):
                click(300, y)
                if grab(box).tobytes() != was:
                    return
            raise AssertionError(("switch did not change", y))

        flip(header)  # Switch the new rule on
        ACTION, PROTOCOL, MENU = 385, 490, 31

        def probes(px):
            return [grab((px - 20, y - 6, px + 20, y + 6)).tobytes()
                    for y in (header + MENU, header - MENU)]

        def choose(px, entries, index, text_x, picture=None):
            """Open the drop-down at px and click entry `index` (0-based) of `entries`.

            The list opens downwards when there is room and upwards when not; wait until
            it shows on one side, then click the entry on that side. A busy machine can lose
            a click, so check that the field shows something new and otherwise try again."""
            field = (text_x[0], header - 6, text_x[1], header + 6)  # inside the field: the words, not the outline
            refresh()
            def words():
                # Where the ink is; a focus tint or hover colour must not count as a new choice.
                from collections import Counter
                pixels = list(grab(field).convert("L").getdata())
                paper = Counter(pixels).most_common(1)[0][0]
                return [abs(p - paper) > 80 for p in pixels]

            before = words()
            for attempt in range(3):
                shut = probes(px)
                click(px, header)
                for _ in range(30):
                    now = probes(px)
                    if now != shut:
                        break
                    time.sleep(.1)
                else:
                    x("key", "Escape")
                    continue
                down = now[0] != shut[0]
                if picture and attempt == 0:
                    snap(picture, redraw=False)
                # Let the list see the pointer arrive before the button goes down.
                x("mousemove", px, header + MENU * (index + 1) if down else header - MENU * (entries - index))
                time.sleep(.4)
                x("click", 1)
                time.sleep(.6)
                if words() != before:
                    return
                x("key", "Escape")
            raise AssertionError(("drop-down choice did not take", px, index))

        choose(ACTION, 2, 1, (365, 400), "filter-dropdown-action")  # Allow
        choose(PROTOCOL, 4, 2, (453, 490), "filter-dropdown")  # UDP
        above = (220, header - 191 + 45, 470, header - 191 + 65)  # name of the rule above it
        before_move = grab(above).tobytes()
        for _ in range(3):
            click(width - 199, header)  # Move it up
            if grab(above).tobytes() != before_move:
                break
        else:
            raise AssertionError("rule did not move up")
        header -= 191
        flip(header)  # Switch it off in its new position
        click(width - 84, header)  # Delete it
        snap("filter-undo")
        click(469, height - 124)  # Undo
        time.sleep(.5)
        click(225, height - 41)
        for _ in range(50):
            if config.read_bytes() != original:
                break
            time.sleep(.1)
        rules = tomllib.loads(config.read_text())["profiles"][0]["filter"]["rules"]
        assert [(r["id"], r["enabled"], r["action"], r.get("protocol")) for r in rules] == [
            ("example-000", True, "block", "tcp"), ("example-001", True, "block", "tcp"),
            ("", False, "allow", "udp"), ("example-002", True, "block", "tcp")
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
