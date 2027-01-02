#!/usr/bin/env python3
"""Makes map.bin, cities.tsv and countries.tsv, next to this file: python3 assets/map/make.py FOLDER

FOLDER keeps what is downloaded, about 250 MB. MAP-LICENSE.txt says where it is from.

map.bin has eight layers: land, lakes, rivers and borders for the whole world, then the same for
a part of it. Each is the number of its lines, and for each line the number of points and those as
longitude and latitude, where 180 degrees are 32767. All numbers are little-endian, 32 bits for
numbers of something and 16 for angles.

cities.tsv has the largest city first: name, Arabic name if there is one, country, latitude,
longitude, and for large ones other English names, with a comma between them.
"""

import csv
import io
import json
import struct
import subprocess
import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).parent
EARTH = "https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/"
NAMES = "https://download.geonames.org/export/dump/"
UNIT = 32767 / 180
# Parts of a city, and what is no longer one.
NO_CITY = {"PPLX", "PPLH", "PPLQ", "PPLW", "PPLCH"}


def fetch(folder, base, name):
    file = folder / name
    if not file.exists():
        part = file.with_suffix(".part")
        subprocess.run(["curl", "-fsSL", "--retry", "5", base + name, "-o", part], check=True)
        part.rename(file)
    return file


def lines(file):
    for feature in json.loads(file.read_text())["features"]:
        shape = feature["geometry"]
        if not shape:
            continue
        parts = shape["coordinates"]
        match shape["type"]:
            case "LineString":
                yield parts
            case "MultiLineString" | "Polygon":
                yield from parts
            case "MultiPolygon":
                for part in parts:
                    yield from part


def simpler(points, near):
    """Without the points that are closer than `near` to the line without them."""
    keep = [False] * len(points)
    keep[0] = keep[-1] = True
    todo = [(0, len(points) - 1)]
    while todo:
        a, b = todo.pop()
        (ax, ay), (bx, by) = points[a], points[b]
        dx, dy = bx - ax, by - ay
        long = dx * dx + dy * dy
        most, place = near * near, None
        for i in range(a + 1, b):
            x, y = points[i][0] - ax, points[i][1] - ay
            t = min(1, max(0, (x * dx + y * dy) / long)) if long else 0
            far = (x - t * dx) ** 2 + (y - t * dy) ** 2
            if far > most:
                most, place = far, i
        if place:
            keep[place] = True
            todo += [(a, place), (place, b)]
    return [p for p, k in zip(points, keep) if k]


def layer(file, near, closed, smallest):
    found = []
    for line in lines(file):
        line = [p[:2] for p in line]
        size = max(max(p[i] for p in line) - min(p[i] for p in line) for i in (0, 1))
        if size < smallest:
            continue
        line = simpler(line, near)
        found.append([(round(x * UNIT), round(y * UNIT)) for x, y in line])
    found = [line for line in found if len(line) >= (4 if closed else 2)]
    data = struct.pack("<I", len(found))
    for line in found:
        data += struct.pack(f"<I{2 * len(line)}h", len(line), *(n for p in line for n in p))
    print(f"{file.name}: {len(found)} lines, {sum(map(len, found))} points, {len(data)} bytes")
    return data


def rows(file, name):
    with zipfile.ZipFile(file) as archive, archive.open(name) as text:
        for line in io.TextIOWrapper(text, "utf8"):
            yield line.rstrip("\n").split("\t")


ARAB = set("AE BH DJ DZ EG IQ JO KM KW LB LY MA MR OM PS QA SA SD SO SY TN YE".split())
LARGE = 100_000


def written_in_arabic(names):
    """One whose language nobody has noted. Persian and Urdu have letters of their own."""
    for name in names.split(","):
        if name and all("\u0621" <= c <= "\u064a" or c == " " for c in name):
            return name
    return ""


def other_english(file, cities):
    found = {}
    for row in rows(file, "alternateNamesV2.txt"):
        _, city, language, name, _, _, colloquial, _, *_ = row
        about = cities.get(city)
        if language != "en" or not about or about[0] < LARGE or colloquial or "," in name:
            continue
        names = found.setdefault(city, [])
        # What begins in the same way is found already.
        same = lambda a, b: a.lower().startswith(b.lower())
        if len(names) < 3 and not any(same(n, name) for n in [about[1], *names]):
            names.append(name)
    return found


def arabic(file, cities):
    """The best Arabic name for each city: a preferred one, and none that is out of use."""
    best = {}
    for row in rows(file, "alternateNamesV2.txt"):
        _, city, language, name, preferred, _, colloquial, historic, *_ = row
        if language == "ar" and city in cities and not colloquial and not historic:
            # Without the vowels, and without what tells it from others: the country is there too.
            name = "".join(c for c in name if not "\u064b" <= c <= "\u0652").split("،")[0]
            name = name.split("(")[0].strip()
            if name and (city not in best or preferred and not best[city][1]):
                best[city] = (name, preferred)
    return {city: name for city, (name, _) in best.items()}


def main(folder):
    folder.mkdir(parents=True, exist_ok=True)
    earth = lambda name: fetch(folder, EARTH, f"ne_{name}.geojson")
    data = b""
    for scale, near, smallest in (("50m", 0.12, 0.3), ("10m", 0.012, 0.03)):
        data += layer(earth(f"{scale}_land"), near, True, smallest)
        # The large ones are enough.
        data += layer(earth("50m_lakes"), near, True, smallest)
        rivers = "50m" if scale == "10m" else "110m"
        data += layer(earth(f"{rivers}_rivers_lake_centerlines"), near, False, smallest)
        data += layer(earth(f"{scale}_admin_0_boundary_lines_land"), near, False, 0)
    (HERE / "map.bin").write_bytes(data)

    cities, unnoted = {}, {}
    for row in rows(fetch(folder, NAMES, "cities15000.zip"), "cities15000.txt"):
        if row[7] not in NO_CITY:
            cities[row[0]] = (int(row[14]), row[1], row[8], float(row[4]), float(row[5]))
            if row[8] in ARAB:
                unnoted[row[0]] = written_in_arabic(row[3])
    names = fetch(folder, NAMES, "alternateNamesV2.zip")
    other = unnoted | arabic(names, cities)
    more = other_english(names, cities)
    print(f"{len(cities)} cities, {sum(map(bool, other.values()))} with an Arabic name")
    with open(HERE / "cities.tsv", "w") as out:
        for key, (_, name, country, north, east) in sorted(
            cities.items(), key=lambda c: (-c[1][0], c[1][1])
        ):
            own = other.get(key, "")
            line = [name, own, country, f"{north:.3f}", f"{east:.3f}"]
            if more.get(key):
                line.append(",".join(more[key]))
            print(*line, sep="\t", file=out)

    countries = {}
    for feature in json.loads(earth("50m_admin_0_countries").read_text())["features"]:
        about = feature["properties"]
        code = about["ISO_A2_EH"]
        # Some have parts far away with the same code.
        if code != "-99" and (code not in countries or about["TYPE"] != "Dependency"):
            countries.setdefault(code, (about["NAME_EN"], about["NAME_AR"]))
    with open(HERE / "countries.tsv", "w") as out:
        writer = csv.writer(out, delimiter="\t", lineterminator="\n", quoting=csv.QUOTE_NONE)
        writer.writerows((code, *names) for code, names in sorted(countries.items()))


main(Path(sys.argv[1]))
