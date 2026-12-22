#!/usr/bin/env python3
"""Makes the image report a real phone, as some games turn away what they don't know.
usage: phone.py <image root>   (system or vendor)

A Pixel 7 with the very Android 13 build this one is made from (TQ3A.230901.001), as in Google's list:
https://developers.google.com/android/binary_transparency/image_info.txt
What the device can do stays as it is: the processor types, the screen and the graphics driver are true."""
import re
import sys
from pathlib import Path

DEVICE, MODEL, BUILD, NUMBER = "panther", "Pixel 7", "TQ3A.230901.001", "10750268"
SET = {
    r"ro\.product\.\w+\.brand": "google",
    r"ro\.product\.\w+\.device": DEVICE,
    r"ro\.product\.\w+\.manufacturer": "Google",
    r"ro\.product\.\w+\.model": MODEL,
    r"ro\.product\.\w+\.name": DEVICE,
    r"ro\.\w+\.build\.fingerprint": f"google/{DEVICE}/{DEVICE}:13/{BUILD}/{NUMBER}:user/release-keys",
    r"ro\.(\w+\.)?build\.tags": "release-keys",
    r"ro\.(\w+\.)?build\.type": "user",
    r"ro\.(\w+\.)?build\.version\.incremental": NUMBER,
    r"ro\.(\w+\.)?build\.date": "Fri Sep  1 00:00:00 UTC 2023",
    r"ro\.(\w+\.)?build\.date\.utc": "1693526400",
    r"ro\.build\.version\.security_patch": "2023-09-01",
    r"ro\.build\.display\.id": BUILD,
    r"ro\.build\.flavor": f"{DEVICE}-user",
    r"ro\.build\.product": DEVICE,
    r"ro\.build\.description": f"{DEVICE}-user 13 {BUILD} {NUMBER} release-keys",
    r"ro\.build\.user": "android-build",
    r"ro\.build\.host": "abfarm",
    r"ro\.board\.platform": "gs201",
    r"ro\.product\.board": DEVICE,
}
DROP = r"ro\.lineage\..*|ro\.lineagelegal\..*|ro\.modversion"

root = Path(sys.argv[1])
for path in sorted(root.rglob("build.prop")):
    lines = []
    for line in path.read_text().splitlines():
        key = line.partition("=")[0]
        if not line.strip() or line.startswith("#") or re.fullmatch(DROP, key):
            continue
        for pattern, value in SET.items():
            if re.fullmatch(pattern, key):
                line = f"{key}={value}"
        lines.append(line)
    path.write_text("\n".join(lines) + "\n")
    left = [l for l in lines if re.search("lineage|waydroid|test-keys|userdebug", l, re.I)]
    if left:
        sys.exit(f"{path}: still says {left}")

# A finished phone, which this now says it is, warns at every start if hardware services Android
# requires are missing (most were left out on purpose), or its own SELinux and one of its kernels
# (the kernel is the host's).
for path in sorted(root.glob("system/etc/vintf/compatibility_matrix*.xml")):
    text = path.read_text().replace('optional="false"', 'optional="true"')
    text = re.sub(r"(<kernel-sepolicy-version>)\d+", r"\g<1>0", text)
    path.write_text(re.sub(r"\n *<kernel .*?</kernel>", "", text, flags=re.S))

# The name in the desktop's volume mixer.
for path in sorted(root.glob("lib*/hw/libasound_module_???_pulse.so")):
    data = path.read_bytes()
    if data.count(b"\0Waydroid\0") != 1:
        sys.exit(f"{path}: not as expected")
    path.write_bytes(data.replace(b"\0Waydroid\0", b"\0Pogue\0\0\0\0"))
