#!/usr/bin/env python3
"""Draw the app icons. Needs Xcode; what it writes is committed, so building the
app doesn't.

    src/NAME.icon   for Icon Composer
    NAME.png        for the Dock, when it isn't the default
    small/NAME.png  for the settings
    Assets.car, Dakiya.icns   the default icon, in every look macOS offers

Layers are flat, hard-edged SVG on a 1024 canvas. The system adds the mask,
highlights, refraction and shadows.
"""
import json, pathlib, plistlib, shutil, subprocess, tempfile

HERE = pathlib.Path(__file__).resolve().parent
DEFAULT = "dakiya"


def poly(points, fill, r=0):
    """A polygon; r rounds its corners by growing it."""
    d = "M" + " L".join(f"{x} {y}" for x, y in points) + "Z"
    s = f' stroke="{fill}" stroke-width="{2*r}" stroke-linejoin="round"' if r else ""
    return f'<path d="{d}" fill="{fill}"{s}/>'


def path(d, fill):
    return f'<path d="{d}" fill="{fill}"/>'


def line(d, color, w, cap="round"):
    return f'<path d="{d}" fill="none" stroke="{color}" stroke-width="{w}" stroke-linecap="{cap}" stroke-linejoin="round"/>'


def rect(x, y, w, h, r, fill):
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="{fill}"/>'


def circle(x, y, r, fill):
    return f'<circle cx="{x}" cy="{y}" r="{r}" fill="{fill}"/>'


def ring(x, y, r, color, w):
    return f'<circle cx="{x}" cy="{y}" r="{r}" fill="none" stroke="{color}" stroke-width="{w}"/>'


def turn(deg, x, y, body):
    return f'<g transform="rotate({deg} {x} {y})">{body}</g>'


def layer(name, *body, glass=True, opacity=1, mono=None):
    """mono replaces the color in the clear and tinted looks, for shapes that go dim there."""
    return {"name": name, "body": "".join(body), "glass": glass, "opacity": opacity, "mono": mono}


def group(*layers, translucency=0, shadow=0.5, kind="neutral", specular=True):
    """Layers from front to back."""
    return {"layers": layers, "translucency": translucency, "shadow": shadow, "kind": kind, "specular": specular}


ICONS = {}


def icon(name, light, dark, *groups):
    assert len(groups) <= 4, name
    ICONS[name] = (light, dark, groups)


# The whole icon is a post box, taking in a letter.
icon("letterbox", ("#F2553F", "#C21F14"), ("#A3221A", "#4A0B07"),
    group(layer("hood", path("M236 214H788C858 214 900 262 900 326C900 350 884 362 862 362H162C140 362 124 350 124 326C124 262 166 214 236 214Z", "#FF7D66"))),
    group(layer("stamp", turn(-5, 512, 360, rect(588, 580, 116, 136, 16, "#2456B8") + circle(646, 648, 32, "#FFD257")), glass=False),
          layer("address", turn(-5, 512, 360, line("M334 640H494", "#CDBCA6", 30) + line("M334 704H436", "#CDBCA6", 30)), glass=False),
          layer("letter", turn(-5, 512, 360, rect(270, 300, 484, 476, 44, "#FFF6E8")))),
    group(layer("slot", rect(170, 316, 684, 124, 40, "#360604"), glass=False)),
    group(layer("base", rect(-40, 868, 1104, 200, 0, "#2A1512"))))

# Kabootar: a carrier pigeon whose wing is an envelope.
icon("kabootar", ("#FFD9C7", "#F58FA0"), ("#5A2A48", "#22122E"),
    group(layer("seal", turn(-14, 590, 560, circle(590, 566, 40, "#D9301F"))),
          layer("flap", turn(-14, 590, 560, poly([(440, 462), (740, 462), (590, 580)], "#E3EAF6", 18))),
          layer("wing", turn(-14, 590, 560, rect(412, 436, 356, 256, 44, "#FFFFFF")))),
    group(layer("eye", circle(338, 336, 34, "#FF9B3D"), circle(338, 336, 17, "#1C1B2A"), glass=False),
          layer("head", path("M212 356a144 144 0 0 1 288 0C500 430 530 470 560 500C480 596 320 610 213 512L212 470Z", "#2F8F8B")),
          layer("beak", poly([(222, 340), (222, 398), (142, 384)], "#FFB457", 16))),
    group(layer("body", path("M500 356C500 440 560 476 640 470C730 462 800 424 868 356C884 340 908 350 906 374C892 640 730 790 512 790C330 790 212 650 212 470C300 520 420 500 500 356Z", "#6D83B5"))),
    group(layer("feet", line("M456 770V862H400", "#D9301F", 34), line("M580 770V862H524", "#D9301F", 34), glass=False), shadow=0.2))

# The dakiya: khaki cap, an envelope for a face, and the moustache.
icon("dakiya", ("#FFCB4F", "#F08A24"), ("#7A4312", "#2E1705"),
    group(layer("moustache", path("M512 672C452 604 356 622 306 696C278 736 226 732 206 682C168 792 268 858 372 826C440 806 488 776 512 736C536 776 584 806 652 826C756 858 856 792 818 682C798 732 746 736 718 696C668 622 572 604 512 672Z", "#2B1A12"))),
    group(layer("badge", circle(512, 262, 50, "#FFD257")),
          layer("visor", path("M216 420H808C836 420 838 446 822 466C770 526 640 540 512 540C384 540 254 526 202 466C186 446 188 420 216 420Z", "#2B1A12")),
          layer("band", rect(232, 350, 560, 84, 20, "#D42A1C")),
          layer("crown", path("M244 372C200 340 184 290 214 252C268 184 392 152 512 152C632 152 756 184 810 252C840 290 824 340 780 372Z", "#A98452"))),
    group(layer("flap", poly([(262, 430), (762, 430), (512, 650)], "#FBC98F", 30)),
          layer("face", rect(224, 380, 576, 512, 84, "#FFF4E2"))))

# The first letter of the name, hanging from an airmail edge.
stripes = "".join(poly([(x, 236), (x + 92, 236), (x + 32, 356), (x - 60, 356)], c)
                  for x, c in zip(range(-90, 1160, 152), ["#D42A1C", "#2456B8"] * 5))
icon("da", ("#FFF8EA", "#F3DFC0"), ("#3A322B", "#14110F"),
    group(layer("stripes", stripes, glass=False),
          layer("edge", rect(-60, 236, 1144, 120, 0, "#FFFFFF"))),
    group(layer("letter", '<path d="M640 330V474H468C404 474 374 500 374 540C374 600 424 646 482 664C540 648 584 628 624 630C672 632 696 676 692 722C684 808 602 856 519 854C420 850 330 790 280 696" fill="none" stroke="#D42A1C" stroke-width="108" stroke-miterlimit="8"/>', mono="#FFFFFF")))

# The round: an envelope for a frame, postmarks for wheels.
icon("bicycle", ("#A5EBCF", "#23A794"), ("#12584F", "#04211F"),
    group(layer("seal", turn(-7, 500, 470, circle(490, 492, 46, "#D9301F"))),
          layer("flap", turn(-7, 500, 470, poly([(306, 354), (674, 354), (490, 508)], "#FFD9A0", 20))),
          layer("envelope", turn(-7, 500, 470, rect(270, 322, 440, 306, 52, "#FFF7E8")))),
    group(layer("hubs", circle(282, 700, 48, "#FFD257"), circle(752, 700, 48, "#FFD257")),
          layer("frame", line("M752 700L672 236H800", "#E2402D", 48), line("M282 700L400 560", "#E2402D", 48), line("M330 330L318 280", "#E2402D", 40), line("M256 268H384", "#5B1A14", 60))),
    group(layer("wheels", ring(282, 700, 138, "#FFFFFF", 50), ring(752, 700, 138, "#FFFFFF", 50))))

# Jhola: the satchel, its flap cut like an envelope's.
icon("jhola", ("#7CC4F2", "#2D6BC4"), ("#17396E", "#08152E"),
    group(layer("buckle", circle(512, 664, 48, "#FFD257")),
          layer("flap", path("M250 452H774C814 452 832 492 802 520L566 734C534 762 490 762 458 734L222 520C192 492 210 452 250 452Z", "#E39A58")),
          layer("bag", rect(180, 440, 664, 432, 96, "#A9592A"))),
    group(layer("letter-front", turn(9, 640, 420, rect(536, 270, 216, 280, 30, "#FF5F49"))),
          layer("letter-middle", turn(-3, 480, 380, rect(376, 196, 232, 320, 30, "#FFFFFF"))),
          layer("letter-back", turn(-14, 370, 400, rect(276, 290, 200, 260, 30, "#FFD98A")))),
    group(layer("strap", line("M226 560L372 -60", "#7A3D1B", 58, "butt"), line("M798 560L652 -60", "#7A3D1B", 58, "butt"))))

# Night runner: the lantern that mail runners carried.
icon("lantern", ("#4B3FA8", "#1A1650"), ("#2A2468", "#0A0824"),
    group(layer("base", rect(272, 776, 480, 104, 44, "#E5572F")),
          layer("cap", path("M332 344C332 246 412 196 512 196C612 196 692 246 692 344Z", "#E5572F"), rect(272, 316, 480, 72, 36, "#E5572F"))),
    group(layer("seal", circle(512, 602, 42, "#D9301F")),
          layer("flap", poly([(392, 492), (632, 492), (512, 592)], "#FFE2B4", 18)),
          layer("letter", rect(352, 464, 320, 232, 42, "#FFFFFF"))),
    group(layer("pane", path("M322 372H702C762 460 762 700 702 792H322C262 700 262 460 322 372Z", "#FFC23D"))),
    group(layer("handle", line("M322 340C250 40 774 40 702 340", "#E5572F", 40)),
          layer("glow-inner", circle(512, 580, 360, "#A567D8"), glass=False, opacity=0.6),
          layer("glow-outer", circle(512, 580, 480, "#7A55D8"), glass=False, opacity=0.35), shadow=0))

# Runners feared one thing on the forest road.
def both(body):
    return body + f'<g transform="translate(1024 0) scale(-1 1)">{body}</g>'

icon("tiger", ("#3FB58A", "#0D5E55"), ("#0C4038", "#031714"),
    group(layer("nose", path("M448 588H576C608 588 616 618 596 638L540 690C524 704 500 704 484 690L428 638C408 618 416 588 448 588Z", "#2B1A12")),
          layer("eyes", both(circle(376, 452, 40, "#2B1A12") + circle(388, 440, 12, "#FFFFFF")), glass=False),
          layer("brow", poly([(498, 316), (526, 316), (512, 440)], "#2B1A12", 14),
                both(poly([(424, 316), (450, 316), (456, 392)], "#2B1A12", 14)), glass=False)),
    group(layer("flap", poly([(246, 336), (778, 336), (512, 640)], "#FFA53A", 40))),
    group(layer("cheeks", both(poly([(196, 520), (196, 590), (268, 555)], "#2B1A12", 14) + poly([(196, 650), (196, 712), (256, 681)], "#2B1A12", 14)), glass=False),
          layer("muzzle", path("M512 610L754 838H270Z", "#FFF1DC"), glass=False),
          layer("face", rect(168, 290, 688, 556, 112, "#F5801F"))),
    group(layer("inner-ears", both(circle(268, 290, 48, "#FFE0BA")), glass=False),
          layer("ears", both(circle(268, 290, 104, "#F5801F")))))

# Patang: the letter is up there, you hold the string.
def fly(body):
    return turn(14, 540, 420, body)

icon("patang", ("#5CC8FF", "#1667D9"), ("#123E8A", "#050F2B"),
    group(layer("seal", fly(circle(540, 420, 54, "#FFFFFF"))),
          layer("top-left", fly(poly([(526, 142), (526, 406), (262, 406)], "#FF4B30", 12))),
          layer("bottom-right", fly(poly([(554, 698), (554, 434), (818, 434)], "#FF4B30", 12)))),
    group(layer("top-right", fly(poly([(554, 142), (554, 406), (818, 406)], "#FFC533", 12))),
          layer("bottom-left", fly(poly([(526, 698), (526, 434), (262, 434)], "#FFF3DC", 12)))),
    group(layer("tail", fly(poly([(540, 716), (462, 826), (618, 826)], "#FF4F8B", 18)))),
    group(layer("string", line("M540 420C560 700 300 640 250 800C222 890 180 960 90 1080", "#FFFFFF", 20), glass=False), shadow=0.2))

# First post: the day's mail, coming up like the sun.
icon("sunrise", ("#FFC2A1", "#8E7BEA"), ("#4A2B6B", "#120E33"),
    group(layer("pocket", path("M180 540C180 506 216 490 242 512L470 700C496 720 528 720 554 700L782 512C808 490 844 506 844 540V786A88 88 0 0 1 756 874H268A88 88 0 0 1 180 786Z", "#FFFFFF")), translucency=0.7),
    group(layer("sun", '<clipPath id="bands">', *(rect(200, y, 624, h, 0, "#000") for y, h in ((170, 216), (402, 58), (482, 48), (560, 130))),
                '</clipPath><g clip-path="url(#bands)">', circle(512, 426, 246, "#FF4A2E"), "</g>")),
    group(layer("back", path("M180 520C180 490 192 472 214 454L452 262C488 234 536 234 572 262L810 454C832 472 844 490 844 520V786A88 88 0 0 1 756 874H268A88 88 0 0 1 180 786Z", "#FFE3D2")), translucency=0.3))


def color(value):
    rgb = [int(value[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    return "srgb:" + ",".join(f"{c:.5f}" for c in rgb + [1])


def gradient(pair):
    return {"linear-gradient": [color(c) for c in pair],
            "orientation": {"start": {"x": 0.5, "y": 0}, "stop": {"x": 0.5, "y": 1}}}


def write(name):
    """Write the document for Icon Composer."""
    light, dark, groups = ICONS[name]
    doc = HERE / "src" / f"{name}.icon"
    shutil.rmtree(doc, ignore_errors=True)
    (doc / "Assets").mkdir(parents=True)
    out = []
    for g in groups:
        layers = []
        for l in g["layers"]:
            file = f"{l['name']}.svg"
            (doc / "Assets" / file).write_text(
                f'<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">{l["body"]}</svg>\n')
            layers.append({"glass": l["glass"], "image-name": file, "name": l["name"], "opacity": l["opacity"]})
            if l["mono"]:
                layers[-1]["fill-specializations"] = [{"appearance": "tinted", "value": {"solid": color(l["mono"])}}]
        out.append({"layers": layers, "lighting": "individual", "specular": g["specular"],
                    "shadow": {"kind": g["kind"], "opacity": g["shadow"]},
                    "translucency": {"enabled": g["translucency"] > 0, "value": g["translucency"]}})
    (doc / "icon.json").write_text(json.dumps({
        "fill-specializations": [{"value": gradient(light)}, {"appearance": "dark", "value": gradient(dark)}],
        "groups": out,
        "supported-platforms": {"squares": ["macOS"]},
    }, indent=2) + "\n")
    return doc


# Saves the pictures that actool made, which have the margins of the Dock.
EXPORT = """
ObjC.import('AppKit');
function run([bundle, out, ...names]) {
    const from = $.NSBundle.bundleWithPath(bundle);
    for (const name of names) {
        for (const [dir, px] of [['', 512], ['small/', 144]]) {
            const rep = $.NSBitmapImageRep.alloc.initWithBitmapDataPlanesPixelsWidePixelsHighBitsPerSampleSamplesPerPixelHasAlphaIsPlanarColorSpaceNameBytesPerRowBitsPerPixel(
                null, px, px, 8, 4, true, false, $.NSDeviceRGBColorSpace, 0, 0);
            const context = $.NSGraphicsContext.graphicsContextWithBitmapImageRep(rep);
            context.imageInterpolation = $.NSImageInterpolationHigh;
            $.NSGraphicsContext.setCurrentContext(context);
            from.imageForResource(name).drawInRect($.NSMakeRect(0, 0, px, px));
            rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({})).writeToFileAtomically(`${out}/${dir}${name}.png`, true);
        }
    }
}
"""


def compile(docs, default, out):
    subprocess.run(["xcrun", "actool", *map(str, docs), "--compile", str(out), "--platform", "macosx",
                    "--minimum-deployment-target", "13.0", "--app-icon", default, "--include-all-app-icons",
                    "--output-partial-info-plist", str(out / "partial.plist")], check=True, stdout=subprocess.DEVNULL)


docs = {name: write(name) for name in ICONS}
(HERE / "small").mkdir(exist_ok=True)
with tempfile.TemporaryDirectory() as tmp:
    tmp = pathlib.Path(tmp)
    every, one = tmp / "Icons.bundle/Contents/Resources", tmp / "one"
    every.mkdir(parents=True)
    one.mkdir()
    compile(docs.values(), DEFAULT, every)
    (every.parent / "Info.plist").write_bytes(plistlib.dumps({"CFBundleIdentifier": "dev.dakiya.icons", "CFBundlePackageType": "BNDL"}))
    subprocess.run(["osascript", "-l", "JavaScript", "-e", EXPORT, str(tmp / "Icons.bundle"), str(HERE), *ICONS], check=True)
    # The name macOS looks up is that of the document.
    app = tmp / "Dakiya.icon"
    shutil.copytree(docs[DEFAULT], app)
    compile([app], "Dakiya", one)
    for file in ("Assets.car", "Dakiya.icns"):
        shutil.copy(one / file, HERE / file)
