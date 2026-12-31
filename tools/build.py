#!/usr/bin/env python3
"""Builds the pages of Mostik's site (the gh-pages branch) in Russian and English.

    python3 tools/build.py      # from the root of the branch

Writes index.html, features/, why/, plugins/, download/, faq/ and the same under en/, 404.html and
sitemap.xml. Pictures are img/shots/<ru|en>/<name>-<width>.webp, named in SHOTS. style.css goes into the pages. Texts live here:
edit this file and run it again, never the HTML it writes.
"""

import json
import os
import re
from html import escape

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BASE = "https://mostik-dev.github.io/Mostik/"
GH = "https://github.com/mostik-dev/Mostik"
LATEST = GH + "/releases/latest"
DL = {
    "linux": LATEST + "/download/Mostik_linux_amd64.AppImage",
    "legacy": LATEST + "/download/Mostik_linux-legacy_amd64.AppImage",
    "deb": LATEST + "/download/Mostik_linux_amd64.deb",
    "rpm": LATEST + "/download/Mostik_linux_x86_64.rpm",
    "windows": LATEST + "/download/Mostik_windows_x64-setup.exe",
    "macos": LATEST + "/download/Mostik_macos_aarch64.dmg",
}
VERSION, RELEASED = "0.13.0", "2026-12-31"  # the latest release when built; site.js shows a newer one
CATALOG = "https://github.com/mostik-dev/mostik-catalog"
MCP = "https://github.com/mostik-dev/mostik-plugin-mcp"
BACKGROUNDS = "https://github.com/mostik-dev/mostik-plugin-chat-backgrounds"
PACKAGES = "https://github.com/mostik-dev/packages/releases/download/repodata"
PLUGIN_DOCS = GH + "/blob/main/docs/plugins.md"
CHANGELOG = GH + "/blob/main/CHANGELOG.md"
# What a screenshot is shown at: the whole width of the page, or beside text (7 of 12 columns from 940px).
WIDE = "(max-width: 1100px) 100vw, 1060px"
SPLIT = "(min-width: 940px) 600px, calc(100vw - 48px)"

# The files of the pictures by language: their names say what is on them, in the words people search by.
SHOTS = {
    "hero": ("mostik-klient-yandex-telemosta", "mostik-yandex-telemost-desktop-client"),
    "thread": ("telemost-tred-temnaya-tema", "telemost-thread-dark-theme"),
    "search": ("telemost-poisk-soobscheniy", "telemost-message-search"),
    "voice": ("telemost-golosovye-soobscheniya", "telemost-voice-messages"),
    "schedule": ("telemost-otlozhennaya-otpravka", "telemost-scheduled-message"),
    "status": ("telemost-status-so-srokom", "telemost-custom-status"),
    "preferences": ("mostik-temy-oformleniya", "mostik-themes-preferences"),
    "plugins": ("mostik-katalog-pluginov", "mostik-plugin-catalog"),
    "plugin-tools": ("mostik-mcp-dlya-ii-agentov", "mostik-mcp-for-ai-agents"),
    "bg-space": ("telemost-fon-chata-kosmos", "telemost-chat-backdrop-space"),
    "bg-waves": ("telemost-fon-chata-volny", "telemost-chat-backdrop-waves"),
    "bg-forest": ("telemost-fon-chata-les", "telemost-chat-backdrop-forest"),
    "bg-mountains": ("telemost-fon-chata-gory-sneg", "telemost-chat-backdrop-mountains-snow"),
    "bg-dunes": ("telemost-fon-chata-dyuny", "telemost-chat-backdrop-dunes"),
    "bg-doodles": ("telemost-fon-chata-risunki", "telemost-chat-backdrop-doodles"),
}
# Width and height of a picture, and the widths it is kept at.
SIZES = {"hero": (1400, 1050, (700, 1400, 2100))}
SMALL = (1000, 700, (500, 1000, 2000))
USUAL = (1360, 900, (680, 1360, 2720))
THIRD = "(min-width: 1120px) 341px, (min-width: 700px) 46vw, calc(100vw - 48px)"

PAGES = ["", "features/", "why/", "plugins/", "download/", "faq/"]

# Lucide-style icons (24×24, stroke).
ICONS = {
    "chats": '<path d="M14 9a2 2 0 0 1-2 2H6l-4 4V4a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2z"/><path d="M18 9h2a2 2 0 0 1 2 2v11l-4-4h-6a2 2 0 0 1-2-2v-1"/>',
    "edit": '<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>',
    "file": '<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/>',
    "search": '<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/>',
    "bell": '<path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9"/><path d="M10.3 21a1.94 1.94 0 0 0 3.4 0"/>',
    "video": '<path d="m22 8-6 4 6 4V8Z"/><rect width="14" height="12" x="2" y="6" rx="2" ry="2"/>',
    "voice": '<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><path d="M12 19v3"/>',
    "check": '<path d="M18 6 7 17l-5-5"/><path d="m22 10-7.5 7.5L13 16"/>',
    "keyboard": '<rect width="20" height="16" x="2" y="4" rx="2"/><path d="M6 8h.01M10 8h.01M14 8h.01M18 8h.01M8 12h.01M12 12h.01M16 12h.01M7 16h10"/>',
    "palette": '<circle cx="13.5" cy="6.5" r=".5"/><circle cx="17.5" cy="10.5" r=".5"/><circle cx="8.5" cy="7.5" r=".5"/><circle cx="6.5" cy="12.5" r=".5"/><path d="M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125-.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554C21.965 6.012 17.461 2 12 2z"/>',
    "puzzle": '<path d="M15.39 4.39a1 1 0 0 0 1.68-.474 2.5 2.5 0 1 1 3.014 3.015 1 1 0 0 0-.474 1.68l1.683 1.682a2.414 2.414 0 0 1 0 3.414L19.61 15.39a1 1 0 0 1-1.68-.474 2.5 2.5 0 1 0-3.014 3.015 1 1 0 0 1 .474 1.68l-1.683 1.682a2.414 2.414 0 0 1-3.414 0L8.61 19.61a1 1 0 0 0-1.68.474 2.5 2.5 0 1 1-3.014-3.015 1 1 0 0 0 .474-1.68l-1.683-1.682a2.414 2.414 0 0 1 0-3.414L4.39 8.61a1 1 0 0 1 1.68.474 2.5 2.5 0 1 0 3.014-3.015 1 1 0 0 1-.474-1.68l1.683-1.682a2.414 2.414 0 0 1 3.414 0z"/>',
    "clock": '<circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/>',
    "bot": '<path d="M12 8V4H8"/><rect width="16" height="12" x="4" y="8" rx="2"/><path d="M2 14h2M20 14h2M15 13v2M9 13v2"/>',
    "shield": '<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>',
    "smile": '<circle cx="12" cy="12" r="10"/><path d="M8 14s1.5 2 4 2 4-2 4-2"/><path d="M9 9h.01M15 9h.01"/>',
    "window": '<rect width="20" height="16" x="2" y="4" rx="2"/><path d="M2 8h20"/><path d="M6 6h.01M9 6h.01"/>',
    "code": '<path d="m16 18 6-6-6-6"/><path d="m8 6-6 6 6 6"/>',
    "inbox": '<path d="M22 12h-6l-2 3h-4l-2-3H2"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/>',
    "link": '<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>',
    "status": '<circle cx="12" cy="12" r="10"/><path d="M12 6v6l4 2"/><circle cx="19" cy="5" r="3" fill="currentColor"/>',
}


def icon(name):
    return f'<svg class="icon" width="24" height="24" viewBox="0 0 24 24" aria-hidden="true">{ICONS[name]}</svg>'


class Page:
    """One page in one language: its links, images and words."""

    def __init__(self, lang, path):
        self.lang = lang
        self.ru = lang == "ru"
        self.path = path
        depth = path.count("/") + (0 if self.ru else 1)
        self.root = "../" * depth if depth else "./"

    def t(self, ru, en):
        return ru if self.ru else en

    def href(self, path, lang=None):
        lang = lang or self.lang
        target = ("" if lang == "ru" else "en/") + path
        return (self.root + target) if target else self.root

    def url(self, path=None, lang=None):
        lang = lang or self.lang
        path = self.path if path is None else path
        return BASE + ("" if lang == "ru" else "en/") + path

    def img(self, rel):
        return self.root + "img/" + rel

    def file(self, name, width):
        return self.img(f"shots/{self.lang}/{SHOTS[name][0 if self.ru else 1]}-{width}.webp")

    def shot(self, name, alt, eager=False, frame=True, zoom=True, half=False, sizes=None):
        width, height, kept = SIZES.get(name) or (SMALL if name.startswith("bg-") else USUAL)
        srcset = ", ".join(f"{self.file(name, w)} {w}w" for w in kept)
        load = 'fetchpriority="high"' if eager else 'loading="lazy" decoding="async"'
        cls = ' class="frame"' if frame else ""
        sizes = sizes or (SPLIT if half else WIDE)
        image = (f'<img{cls} src="{self.file(name, kept[1])}" srcset="{srcset}" '
                 f'sizes="{sizes}" width="{width}" height="{height}" {load} alt="{escape(alt)}">')
        return f'<a class="zoom" href="{self.file(name, kept[-1])}">{image}</a>' if zoom else image

    def version(self):
        """The latest release as known when the page was built: site.js puts a newer one in its place."""
        y, m, d = RELEASED.split("-")
        months = self.t("января февраля марта апреля мая июня июля августа сентября октября ноября декабря",
                        "January February March April May June July August September October November December").split()
        when = f"{int(d)} {months[int(m) - 1]} {y}"
        text = self.t(f"Версия {VERSION} от {when} г.", f"Version {VERSION}, {when}")
        return f'<span class="version" data-version>{text}</span>'


def downloads(p):
    t = p.t
    items = [
        ("linux", t("Скачать для Linux", "Download for Linux"), t("AppImage, x86-64", "AppImage, x86-64")),
        ("windows", t("Скачать для Windows", "Download for Windows"), t("Windows 10 и 11, x64", "Windows 10 and 11, x64")),
        ("macos", t("Скачать для macOS", "Download for macOS"), t("Apple Silicon, DMG", "Apple Silicon, DMG")),
    ]
    lis = "\n".join(
        f'      <li><a class="dl" data-os="{os_}" href="{DL[os_]}"><b>{a}</b><span>{b}</span></a></li>'
        for os_, a, b in items)
    return f'<ul class="downloads">\n{lis}\n    </ul>'


def download_table(p):
    """Every build for the system it is for."""
    t = p.t
    rows = [
        ("windows", t("<b>Windows</b> 10 и 11, x64", "<b>Windows</b> 10 and 11, x64"), "windows", ".exe"),
        ("macos", t("<b>macOS</b>, Apple Silicon (M1 и новее)", "<b>macOS</b>, Apple Silicon (M1 and newer)"), "macos", ".dmg"),
        ("deb", "<b>Debian</b> 12+, <b>Ubuntu</b> 22.04+, <b>Linux Mint</b> 21+", "linux", ".deb"),
        ("rpm", "<b>Fedora</b>, <b>openSUSE</b> Tumbleweed", "linux", ".rpm"),
        ("linux", t("<b>Arch</b> и другие Linux с glibc 2.39+", "<b>Arch</b> and other Linux with glibc 2.39+"), "linux", "AppImage"),
        ("legacy", t("Linux со старой glibc", "Linux with an older glibc"), "linux", "AppImage legacy"),
    ]
    get = t("Скачать", "Download")
    body = "\n".join(
        f'          <tr data-os="{os_}"><th scope="row">{name}</th><td><a class="get" href="{DL[key]}">{get} {kind}</a></td></tr>'
        for key, name, os_, kind in rows)
    return f'''<div class="table-wrap">
      <table class="builds">
        <thead><tr><th scope="col">{t("Система", "System")}</th><th scope="col">{t("Последняя версия", "Latest version")}</th></tr></thead>
        <tbody>
{body}
        </tbody>
      </table>
    </div>'''


NAV = [
    ("features/", "Возможности", "Features"),
    ("why/", "Почему Мостик", "Why Mostik"),
    ("plugins/", "Плагины и ИИ", "Plugins & AI"),
    ("download/", "Скачать", "Download"),
    ("faq/", "Вопросы", "FAQ"),
]


def header(p):
    t = p.t
    items = []
    for path, ru, en in NAV:
        cur = ' aria-current="page"' if p.path == path else ""
        items.append(f'<li><a href="{p.href(path)}"{cur}>{t(ru, en)}</a></li>')
    items.append(f'<li><a href="{GH}">GitHub</a></li>')
    other = "en" if p.ru else "ru"
    items.append(f'<li class="lang"><a href="{p.href(p.path, other)}" hreflang="{other}" lang="{other}">'
                 f'{"English" if p.ru else "Русский"}</a></li>')
    nav = "\n      ".join(items)
    return f'''<header class="top">
  <nav class="nav wrap" aria-label="{t("Разделы", "Sections")}">
    <a class="brand" href="{p.href("")}"><img src="{p.img("logo-96.png")}" width="36" height="36" alt="">{t("Мостик", "Mostik")}</a>
    <ul>
      {nav}
    </ul>
  </nav>
</header>'''


def page_hero(p, title, lead):
    t = p.t
    name = dict((path, t(ru, en)) for path, ru, en in NAV)[p.path]
    return f'''<div class="band"><div class="page-hero wrap">
    <nav aria-label="{t("Где вы", "Where you are")}"><ol class="crumbs"><li><a href="{p.href("")}">{t("Мостик", "Mostik")}</a></li><li aria-current="page">{name}</li></ol></nav>
    <h1>{title}</h1>
    <p class="lead">{lead}</p>
  </div></div>'''


def cta(p):
    t = p.t
    return f'''<section class="cta">
  <div class="wrap">
    <h2>{t("Попробуйте Мостик", "Try Mostik")}</h2>
    <p>{t("Бесплатно, без регистрации: войдите своим Яндекс ID, и чаты Телемоста откроются в отдельном окне.",
          "Free, no sign-up: sign in with your Yandex ID and your Telemost chats open in a window of their own.")}</p>
    {downloads(p)}
    <p class="hero-note">{p.version()}<a href="{p.href("download/")}">{t("Как установить", "How to install")}</a> ·
      <a href="{LATEST}">{t("Все файлы релиза", "All release files")}</a></p>
  </div>
</section>'''


def footer(p):
    t = p.t
    links = [
        (p.href("features/"), t("Возможности", "Features")),
        (p.href("why/"), t("Сравнение с веб-версией", "Compared with the web client")),
        (p.href("plugins/"), t("Плагины", "Plugins")),
        (p.href("download/"), t("Установка", "Install")),
        (p.href("faq/"), t("Вопросы", "FAQ")),
        (GH, t("Исходный код", "Source code")),
        (CHANGELOG, t("Список изменений", "Changelog")),
        (GH + "/issues", t("Ошибки и предложения", "Bugs and ideas")),
        (GH + "/blob/main/LICENSE", t("Лицензия MIT", "MIT license")),
    ]
    lis = "\n      ".join(f'<li><a href="{h}">{n}</a></li>' for h, n in links)
    return f'''<footer>
  <div class="wrap">
    <ul>
      {lis}
    </ul>
    <p>{t("Мостик не связан с ООО «Яндекс» и не поддерживается им. «Яндекс» и «Телемост» являются товарными знаками их правообладателя.",
          "Mostik is not affiliated with or endorsed by Yandex LLC. Yandex and Telemost are trademarks of their owner.")}</p>
  </div>
</footer>'''


def styles():
    """style.css without comments and indents, to go into each page: the first screen waits for no other file."""
    with open(os.path.join(ROOT, "style.css"), encoding="utf-8") as f:
        css = re.sub(r"/\*.*?\*/", "", f.read(), flags=re.S)
    return re.sub(r"\s*\n\s*", "", css).strip()


def document(p, title, description, hero, main, ld=(), og_alt=None):
    t = p.t
    alternates = "\n".join(
        f'<link rel="alternate" hreflang="{lang}" href="{p.url(lang=lang if lang != "x-default" else "ru")}">'
        for lang in ("ru", "en", "x-default"))
    og = BASE + f"img/og-{p.lang}.png"
    lds = "\n".join(f'<script type="application/ld+json">\n{json.dumps(x, ensure_ascii=False, indent=1)}\n</script>' for x in ld)
    return f'''<!DOCTYPE html>
<html lang="{p.lang}" class="no-js">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(title)}</title>
<meta name="description" content="{escape(description)}">
<link rel="canonical" href="{p.url()}">
{alternates}
<meta name="theme-color" content="#2a3446">
<link rel="icon" type="image/png" sizes="32x32" href="{p.img("favicon-32.png")}">
<link rel="apple-touch-icon" href="{p.img("apple-touch-icon.png")}">
<style>{styles()}</style>
<script>document.documentElement.className = "js"</script>
<meta property="og:type" content="website">
<meta property="og:site_name" content="{t("Мостик", "Mostik")}">
<meta property="og:locale" content="{t("ru_RU", "en_US")}">
<meta property="og:locale:alternate" content="{t("en_US", "ru_RU")}">
<meta property="og:url" content="{p.url()}">
<meta property="og:title" content="{escape(title)}">
<meta property="og:description" content="{escape(description)}">
<meta property="og:image" content="{og}">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="{escape(og_alt or t("Два окна Мостика: тёмная и светлая тема чатов Телемоста", "Two Mostik windows: Telemost chats in a dark and a light theme"))}">
<meta name="twitter:card" content="summary_large_image">
{lds}
<script src="{p.root}site.js" defer></script>
</head>
<body>
<a class="skip" href="#main">{t("К содержанию", "Skip to content")}</a>
{header(p)}
<main id="main">
{hero}
{main}
</main>
{cta(p) if p.path != "download/" else ""}
{footer(p)}
</body>
</html>
'''


def crumbs_ld(p, name):
    return {
        "@context": "https://schema.org",
        "@type": "BreadcrumbList",
        "itemListElement": [
            {"@type": "ListItem", "position": 1, "name": p.t("Мостик", "Mostik"), "item": p.url("")},
            {"@type": "ListItem", "position": 2, "name": name, "item": p.url()},
        ],
    }


def cards(p, items, cls="features"):
    """Feature cards: (icon, title, text, link or None, tag or None)."""
    out = []
    for ic, title, text, link, tag in items:
        tag = f'<span class="tag">{tag}</span>' if tag else ""
        head = f'<a class="card-link" href="{link}">{title}</a>' if link else title
        out.append(f'''        <li><article>
          {icon(ic)}
          <h3>{head}</h3>{tag}
          <p>{text}</p>
        </article></li>''')
    return f'<ul class="{cls}">\n' + "\n".join(out) + "\n      </ul>"


# ---------------------------------------------------------------- home

def home(p):
    t = p.t
    f = p.href("features/")
    hero = f'''<div class="band home"><div class="hero wrap">
    <p class="eyebrow">{t("Неофициальный клиент · открытый код · бесплатно", "Unofficial client · open source · free")}</p>
    <h1>{t("Мостик: чаты Яндекс Телемоста в&nbsp;красивом приложении <span>для Linux, Windows и macOS</span>",
           "Mostik: Yandex Telemost chats in a beautiful app <span>for Linux, Windows and macOS</span>")}</h1>
    <p class="lead">{t("Мостик открывает каналы, личные сообщения, треды и чаты встреч Телемоста в своём окне. Современный продуманный интерфейс, в котором приятно работать весь день: разделы слева, тред сбоку, семь тем и живые фоны.",
                       "Mostik opens Telemost channels, direct messages, threads and meeting chats in a window of its own. A modern, carefully made interface that is a pleasure to work in all day: sections on the left, the thread beside the chat, seven themes and living backdrops.")}</p>
    {downloads(p)}
    <p class="hero-note">{p.version()}{t("Все файлы и список изменений в", "All files and the changelog are in the")} <a href="{LATEST}">{t("последнем релизе на GitHub", "latest release on GitHub")}</a>.
      {t("Мостик не связан с ООО «Яндекс».", "Mostik is not affiliated with Yandex.")}</p>
    <p class="shot">{p.shot("hero", t("Мостик, клиент чатов Яндекс Телемоста: тёмное окно с каналом и открытым тредом на фоне зимних гор, за ним светлое окно на английском",
                              "Mostik, a client for Yandex Telemost chats: a dark window with a channel and an open thread over winter mountains, a light window in Russian behind it"),
                    eager=True, frame=False, zoom=False, sizes="(max-width: 1120px) calc(100vw - 48px), 1072px")}</p>
  </div></div>'''

    highlights = cards(p, [
        ("chats", t("Все чаты Телемоста", "Every kind of Telemost chat"),
         t("Каналы, группы, личные, треды, чаты встреч и рассылки. Треды открываются сбоку и не уводят из чата.",
           "Channels, groups, direct messages, threads, meeting chats and broadcasts. Threads open beside the chat, not instead of it."), f + "#chats", None),
        ("search", t("Поиск, который находит", "Search that finds"),
         t("Ctrl+K ищет людей и сообщения по всей организации. Если по словам как написано ничего нет, Мостик ищет их другие формы.",
           "Ctrl+K finds people and messages across the organization. When the words as typed find nothing, Mostik tries their other forms."), f + "#search", None),
        ("inbox", t("Ничего не потеряется", "Nothing gets lost"),
         t("Черта «Новые», переход к первому непрочитанному, и каждый чат открывается там, где вы его оставили.",
           "A New line, a jump to the first unread message, and each chat opens where you left it."), f + "#unread", None),
        ("clock", t("Отложенная отправка", "Send later"),
         t("Стрелка рядом с «Отправить»: завтра в 9:00, в понедельник или в своё время. Телемост отправит сам, даже если Мостик закрыт.",
           "The arrow beside Send: tomorrow at 9:00, on Monday or at your time. Telemost sends it even with Mostik closed."), f + "#schedule", None),
        ("voice", t("Голосовые и видео", "Voice and video"),
         t("Голосовые с расшифровкой текстом, видео играет прямо в ленте, картинки и файлы до 50 МБ и больше через Яндекс Диск.",
           "Voice messages with a transcript, videos playing right in the feed, images and files, over 50 MB through Yandex Disk."), f + "#media", None),
        ("status", t("Статусы со сроком", "Statuses that expire"),
         t("«На встрече», «В отпуске до…» и свои статусы: в тексте видно, когда он пропадёт. «Не беспокоить» общий с Телемостом.",
           "In a meeting, on vacation until… and your own: the text shows when it goes away. Do not disturb is shared with Telemost."), f + "#status", None),
        ("bot", t("ИИ-агенты в ваших чатах", "AI agents in your chats"),
         t("Плагин MCP даёт Claude Code, Codex, Cursor и другим агентам читать разрешённые чаты и писать с вашего согласия.",
           "The MCP plugin lets Claude Code, Codex, Cursor and other agents read the chats you allow and write with your consent."), p.href("plugins/"), None),
        ("palette", t("Под себя", "Your way"),
         t("Семь тем, светлый и тёмный режим, фоны чатов, горячие клавиши с переназначением, свои emoji, проверка орфографии.",
           "Seven themes, light and dark modes, chat backdrops, shortcuts you can remap, custom emoji, spell checking."), f + "#look", None),
    ], "features four")

    tour_items = [
        ("thread", "thread", t("Треды", "Threads"),
         t("Треды сбоку|Ответы открываются рядом с чатом, под сообщением видно, кто ответил и когда последний ответ. Треды, за которыми вы следите, собраны в «Тредах».",
           "Threads beside the chat|Replies open next to the chat; under a message you see who replied and when. The threads you follow are gathered in Threads.")),
        ("search", "search", t("Поиск", "Search"),
         t("Поиск по всей организации|Ctrl+K (⌘K на macOS): ваши чаты, люди и сообщения сразу, фильтры «Важные», «Мои» и по отправителю.",
           "Search across the organization|Ctrl+K (⌘K on macOS): your chats, people and messages at once, with Important, Mine and sender filters.")),
        ("voice", "voice", t("Голосовые", "Voice"),
         t("Голосовые с расшифровкой|Прослушать или прочитать, что сказали. Над сообщением панель действий: реакция, «Важное», меню.",
           "Voice messages with transcripts|Listen or read what was said. Above a message: a reaction, Important, the menu.")),
        ("schedule", "schedule", t("Отложенная отправка", "Send later"),
         t("Отправить позже|Завтра в 9:00, в понедельник или в выбранное время. Запланированные лежат в «Черновиках и отправленных», их можно изменить или отправить сразу.",
           "Schedule a message|Tomorrow at 9:00, on Monday or at a time you pick. Scheduled messages wait in Drafts & sent, where you can change them or send them now.")),
        ("status", "status", t("Статусы", "Statuses"),
         t("Статусы со сроком|Готовые варианты со своими сроками, недавние статусы и «Очистить через» от 30 минут до выбранной даты.",
           "Statuses with a term|Ready-made ones with their own terms, recent statuses, and Clear after from 30 minutes to a date you pick.")),
        ("themes", "preferences", t("Темы", "Themes"),
         t("Свой вид|Темы Мостика «Сумерки» и «Мох» и пять классических, светлый, тёмный или как в системе, на Linux и Windows белый или цветной значок в трее.",
           "Make it yours|Mostik's Dusk and Moss themes and five classic ones, light, dark or as the system, a white or coloured tray icon on Linux and Windows.")),
        ("plugins", "plugin-tools", t("Плагины", "Plugins"),
         t("Плагины и ИИ-агенты|Каждый инструмент для агентов включается отдельно, доступ к чатам даёте вы, а сообщение от вашего имени по умолчанию уходит только с вашего согласия.",
           "Plugins and AI agents|Each tool for agents has its own switch, you grant access to chats, and a message in your name goes only with your consent.")),
    ]
    alts = {
        "thread": t("Чат Телемоста в Мостике: слева канал, справа открыт тред с ответами", "A Telemost chat in Mostik: the channel on the left, a thread with replies open on the right"),
        "search": t("Поиск сообщений Телемоста в Мостике по слову «релиз»: чаты и сообщения", "Searching Telemost messages in Mostik for “release”: chats and messages"),
        "voice": t("Голосовое сообщение Телемоста с расшифровкой в светлой теме Мостика", "A Telemost voice message with its transcript in Mostik’s light theme"),
        "schedule": t("Отложенная отправка сообщения в Телемост: завтра в 09:00, в понедельник или своё время", "Scheduling a Telemost message: tomorrow at 09:00, on Monday or a custom time"),
        "status": t("Окно статуса Телемоста в Мостике: готовые статусы и сроки", "The Telemost status window in Mostik: ready-made statuses and their terms"),
        "themes": t("Настройки оформления Мостика: светлый и тёмный режим, семь тем", "Mostik’s Appearance preferences: light and dark modes, seven themes"),
        "plugins": t("Инструменты плагина «MCP для агентов» с отдельными переключателями", "The tools of the MCP for agents plugin, each with its own switch"),
    }
    panels = "\n".join(
        f'''      <section id="panel-{k}" data-tab="{label}">
        <h3>{cap.split("|")[0]}</h3>
        <p>{cap.split("|")[1]}</p>
        <p>{p.shot(img, alts[k])}</p>
      </section>''' for k, img, label, cap in tour_items)

    news = [
        ("0.13", "2026-12-31", t("31 декабря 2026", "31 December 2026"), [
            t("Плагины рисуют фон чата и меняют вид сообщений", "Plugins draw chat backdrops and change how messages look"),
            t("Плагин «Фоны чатов» в каталоге: горы, лес, космос, снег", "The Chat backgrounds plugin in the catalog: mountains, a forest, space, snow"),
        ]),
        ("0.12", "2026-12-24", t("24 декабря 2026", "24 December 2026"), [
            t("Пакеты deb и rpm, обновление через apt, dnf и zypper", "deb and rpm packages, updates through apt, dnf and zypper"),
            t("Свои разделы переставляются перетаскиванием", "Your own sections move by dragging"),
            t("Звуки молчат, когда в системе «Не беспокоить»", "Sounds keep quiet while the system is set to Do not disturb"),
        ]),
        ("0.11", "2026-12-19", t("19 декабря 2026", "19 December 2026"), [
            t("Отложенная отправка и вкладка «Запланированные»", "Send later and the Scheduled tab"),
            t("Видео играет прямо в сообщении", "Videos play right in the message"),
            t("Статус до даты и времени, срок виден в тексте", "Statuses until a date and time, the term shown in the text"),
            t("«Пригласить» в окне созвона", "Invite people from the call window"),
            t("Орфография на русском и английском на всех системах", "Spell checking in Russian and English on every system"),
        ]),
    ]
    news_html = "\n".join(
        f'''        <article>
          <h3>{t("Версия", "Version")} {v}</h3>
          <time datetime="{iso}">{when}</time>
          <ul>{"".join(f"<li>{x}</li>" for x in items)}</ul>
        </article>''' for v, iso, when, items in news)

    looks = [
        ("bg-space", t("Космос", "Space"), t("Тема «Вечер», фон чата Телемоста с планетой и звёздами", "The Twilight theme with a planet and stars behind a Telemost chat")),
        ("bg-waves", t("Волны", "Waves"), t("Тема «Океан», светлый чат Телемоста на фоне волн и пузырьков", "The Ocean theme, a light Telemost chat over waves and bubbles")),
        ("bg-forest", t("Лес и светлячки", "A forest and fireflies"), t("Тема «Лес», тёмный чат Телемоста на фоне ночного леса", "The Forest theme, a dark Telemost chat over a forest at night")),
        ("bg-mountains", t("Горы и снег", "Mountains and snow"), t("Тема «Сумерки», светлый чат Телемоста на фоне снежных гор", "The Dusk theme, a light Telemost chat over snowy mountains")),
        ("bg-dunes", t("Дюны и костёр", "Dunes and a campfire"), t("Тема «Закат», тёмный чат Телемоста на фоне дюн с искрами костра", "The Sunset theme, a dark Telemost chat over dunes with campfire sparks")),
        ("bg-doodles", t("Рисунки", "Doodles"), t("Тема «Мох», светлый чат Телемоста на фоне рисунков", "The Moss theme, a light Telemost chat over doodles")),
    ]
    looks_html = "\n".join(
        f'''      <li><article><h3>{name}</h3>
        <p>{p.shot(img, alt, sizes=THIRD)}</p></article></li>''' for img, name, alt in looks)

    main = f'''<section id="get">
  <div class="wrap">
    <h2>{t("Скачать Мостик", "Download Mostik")}</h2>
    {download_table(p)}
    <p class="note">{t("Как установить и подключить репозиторий apt, dnf или zypper:", "How to install and add the apt, dnf or zypper repository:")} <a href="{p.href("download/")}">{t("установка", "install guide")}</a>. {t("Дальше Мостик предложит обновиться сам.", "After that Mostik offers updates by itself.")}</p>
  </div>
</section>

<section id="look" class="alt">
  <div class="wrap">
    <h2>{t("Красиво и по-вашему", "Good-looking, your way")}</h2>
    <p class="section-lead">{t("Семь тем, каждая в светлом и тёмном режиме. А плагин", "Seven themes, each in a light and a dark mode. And the")} <a href="{BACKGROUNDS}">{t("«Фоны чатов»", "Chat backgrounds")}</a> {t("из каталога нарисует за сообщениями горы, лес или космос в цветах вашей темы и пустит поверх снег, светлячков или искры костра. Текст остаётся читаемым.", "plugin from the catalog draws mountains, a forest or space behind the messages in the colours of your theme, with snow, fireflies or campfire sparks over them. The text stays readable.")}</p>
    <ul class="looks">
{looks_html}
    </ul>
  </div>
</section>

<section id="highlights">
  <div class="wrap">
    <h2>{t("Главное", "Highlights")}</h2>
    <p class="section-lead">{t("Всё, что нужно для работы в чатах Телемоста каждый день, в приложении, которое не теряется среди вкладок браузера.",
                              "Everything for working in Telemost chats every day, in an app that does not get lost among browser tabs.")}</p>
      {highlights}
    <p><a class="more" href="{f}">{t("Все возможности", "All features")} →</a></p>
  </div>
</section>

<section id="tour" class="alt">
  <div class="wrap">
    <h2>{t("Посмотрите сами", "Take a look")}</h2>
    <div class="tour" data-tour="{t("Экраны Мостика", "Mostik screens")}">
{panels}
    </div>
  </div>
</section>

<section id="why">
  <div class="wrap">
    <h2>{t("Зачем, если есть веб-версия?", "Why, if there is a web client?")}</h2>
    <p class="section-lead">{t("Мостик работает с теми же чатами, что и Телемост в браузере: коллегам ничего ставить не нужно. Он добавляет то, чего не хватает во вкладке.",
                              "Mostik works with the same chats as Telemost in a browser: colleagues need not install anything. It adds what a browser tab lacks.")}</p>
    <div class="cols">
      <section><h3>{t("Своё окно и трей", "Its own window and tray")}</h3><p>{t("Отметка непрочитанного на значке в трее, число в Dock на macOS, уведомления системы, сворачивание в трей вместо закрытия.", "An unread mark on the tray icon, a count in the macOS Dock, system notifications, minimizing to the tray instead of quitting.")}</p></section>
      <section><h3>{t("Поиск по формам слов", "Search by word forms")}</h3><p>{t("Телемост ищет слова ровно как написаны. Мостик, не найдя «крокодила», найдёт и «крокодилов».", "Telemost searches words exactly as typed. When that finds nothing, Mostik finds other forms of Russian and English words.")}</p></section>
      <section><h3>{t("Современный дизайн", "A modern design")}</h3><p>{t("Всё на привычных местах, важное под рукой, ничего лишнего. Сделано так, чтобы глаза не уставали к вечеру, а чат хотелось открывать.", "Everything is where you expect it, the important things at hand, nothing extra. Easy on the eyes by the evening, and a chat you like to open.")}</p></section>
    </div>
    <p><a class="more" href="{p.href("why/")}">{t("Сравнение с веб-версией", "Compare with the web client")} →</a></p>
  </div>
</section>

<section id="ai" class="alt">
  <div class="wrap split">
    <div>
      <h2>{t("Подключите ИИ-агента к рабочим чатам", "Connect an AI agent to your work chats")}</h2>
      <p>{t("Плагин «MCP для агентов» из каталога Мостика даёт Claude Code, Codex, Cursor и другим клиентам MCP искать и читать разрешённые вами чаты, ждать новых сообщений, собирать требования к задаче и находить вопросы без ответа.",
            "The MCP for agents plugin from Mostik's catalog lets Claude Code, Codex, Cursor and other MCP clients search and read the chats you allow, wait for new messages, gather a task's requirements and find unanswered questions.")}</p>
      <p>{t("Доступ выдаёте вы: к отдельным чатам или разделам, на время или бессрочно. Сообщение от вашего имени по умолчанию уходит, только когда вы согласны; писать без вопросов можно разрешить отдельно.",
            "You grant access to chats or whole sections, for a while or for good. By default a message in your name goes only when you agree; writing without asking is a separate choice.")}</p>
      <p><a class="more" href="{p.href("plugins/")}">{t("Плагины и ИИ-агенты", "Plugins and AI agents")} →</a></p>
    </div>
    {p.shot("plugins", t("Настройки Мостика, раздел «Плагины»: установлен плагин «MCP для агентов» от Мостика, ниже каталог проверенных плагинов",
                         "Mostik's Preferences, Plugins: the MCP for agents plugin by Mostik installed, the catalog of reviewed plugins below"), half=True)}
  </div>
</section>

<section id="news">
  <div class="wrap">
    <h2>{t("Что нового", "What's new")}</h2>
    <p class="section-lead">{t("Мостик обновляется часто: новая версия ставится кнопкой «Обновить» в самом приложении.",
                              "Mostik is updated often: a new version installs with the Update button in the app itself.")}</p>
    <div class="news">
{news_html}
    </div>
    <p><a class="more" href="{CHANGELOG}">{t("Полный список изменений", "Full changelog")} →</a></p>
  </div>
</section>'''

    app_ld = {
        "@context": "https://schema.org",
        "@type": "SoftwareApplication",
        "name": t("Мостик", "Mostik"),
        "alternateName": t("Mostik", "Мостик"),
        "description": t("Бесплатный неофициальный клиент чатов Яндекс Телемоста для Linux, Windows и macOS с открытым кодом.",
                         "A free, open-source unofficial desktop client for Yandex Telemost chats on Linux, Windows and macOS."),
        "url": p.url(""),
        "inLanguage": ["ru", "en"],
        "applicationCategory": "CommunicationApplication",
        "operatingSystem": "Linux, Windows 10, Windows 11, macOS",
        "downloadUrl": LATEST,
        "installUrl": p.url("download/"),
        "softwareVersion": VERSION,
        "screenshot": [
            {
                "@type": "ImageObject",
                "url": BASE + f"img/shots/{p.lang}/{SHOTS['hero'][0 if p.ru else 1]}-{ratio}.webp",
                "width": w,
                "height": h,
                "caption": t("Мостик: чаты Яндекс Телемоста в тёмной и светлой теме", "Mostik: Yandex Telemost chats in a dark and a light theme"),
            }
            for ratio, w, h in (("16x9", 1600, 900), ("4x3", 1600, 1200), ("1x1", 1200, 1200))
        ],
        "image": BASE + "img/icon-512.png",
        "license": "https://opensource.org/licenses/MIT",
        "isAccessibleForFree": True,
        "offers": {"@type": "Offer", "price": "0", "priceCurrency": t("RUB", "USD")},
        "codeRepository": GH,
        "sameAs": [GH],
    }
    site_ld = {"@context": "https://schema.org", "@type": "WebSite", "name": t("Мостик", "Mostik"), "url": p.url(""), "inLanguage": p.lang}
    return document(
        p,
        t("Мостик: чаты Яндекс Телемоста в приложении для Linux, Windows и macOS", "Mostik: Yandex Telemost chats in an app for Linux, Windows and macOS"),
        t("Бесплатный клиент чатов Яндекс Телемоста для Linux, Windows и macOS: каналы, треды, поиск по формам слов, отложенная отправка, уведомления, созвоны и плагины для ИИ-агентов. Открытый код, MIT.",
          "A free desktop client for Yandex Telemost chats on Linux, Windows and macOS: channels, threads, search by word forms, scheduled messages, notifications, calls and plugins for AI agents. Open source, MIT."),
        hero, main, ld=[app_ld, site_ld])


# ---------------------------------------------------------------- features

def features(p):
    t = p.t
    hero = page_hero(p, t("Возможности Мостика, клиента Яндекс Телемоста", "What Mostik, a Yandex Telemost client, can do"),
                     t("Всё для ежедневной работы в чатах Телемоста: треды, поиск, файлы, голосовые, статусы, уведомления и созвоны. Ниже по разделам, со скриншотами.",
                       "Everything for daily work in Telemost chats: threads, search, files, voice, statuses, notifications and calls. Section by section, with screenshots."))

    def block(anchor, title, body, shot=None, alt="", flip=False):
        if shot:
            return f'''<section class="feature split{" flip" if flip else ""}" id="{anchor}">
      <div>
        <h2>{title}</h2>
        {body}
      </div>
      {p.shot(shot, alt, half=True)}
    </section>'''
        return f'''<section class="feature prose" id="{anchor}">
      <h2>{title}</h2>
      {body}
    </section>'''

    def ul(*items):
        return "<ul>" + "".join(f"<li>{x}</li>" for x in items) + "</ul>"

    keys = [
        ("Ctrl+K", "⌘K", t("Поиск", "Search")),
        ("Ctrl+,", "⌘,", t("Настройки", "Preferences")),
        ("Alt+← / Alt+→", "⌘[ / ⌘]", t("Назад и вперёд по чатам", "Back and forward between chats")),
        ("Ctrl+B / Ctrl+I", "⌘B / ⌘I", t("Жирный и курсив", "Bold and italic")),
        ("Ctrl+Shift+X", "⇧⌘X", t("Зачёркнутый", "Strikethrough")),
        ("Ctrl+Shift+K", "⇧⌘U", t("Ссылка на выделенный текст", "Link on the selected text")),
        ("Ctrl+= / Ctrl+- / Ctrl+0", "⌘= / ⌘- / ⌘0", t("Масштаб интерфейса", "Zoom the interface")),
        ("Enter", "↩", t("Отправить (или новая строка, если отправка по Ctrl+Enter)", "Send (or a new line, if Ctrl+Enter sends)")),
        ("Shift+Enter", "⇧↩", t("Новая строка", "New line")),
        ("Ctrl+Enter", "⌘↩", t("Отправить, если так выбрано в настройках", "Send, if so chosen in Preferences")),
    ]
    kbd = lambda s: " / ".join("+".join(f"<kbd>{k}</kbd>" for k in part.split("+")) if "+" in part and len(part) > 1 else f"<kbd>{part}</kbd>" for part in s.split(" / "))
    key_rows = "\n".join(f"<tr><td>{kbd(a)}</td><td>{kbd(b)}</td><td>{c}</td></tr>" for a, b, c in keys)

    main = f'''<div class="body">
  <div class="wrap">
    {block("chats", t("Каналы, группы, личные и треды", "Channels, groups, direct messages and threads"),
           f"<p>{t('Все виды чатов Телемоста: каналы, группы, личные сообщения, чат с собой, чаты встреч и каналы-рассылки. Боковая панель разбита на разделы: «Избранное», «Каналы», «Личные сообщения», «Чаты встреч» и ваши собственные, со своим порядком и emoji.', 'Every kind of Telemost chat: channels, groups, direct messages, notes to self, meeting chats and broadcast channels. The sidebar has sections: Starred, Channels, Direct messages, Meeting chats and your own, in your order and with emoji.')}</p>"
           + ul(t("Треды открываются панелью рядом с чатом, в том числе в личных сообщениях.", "Threads open in a pane beside the chat, in direct messages too."),
                t("«Треды» собирают треды, за которыми вы следите, «Черновики и отправленные» черновики чатов и тредов.", "Threads gathers the threads you follow, Drafts & sent the drafts of chats and threads."),
                t("«Найти беседу…» находит и публичные каналы, где вас нет, и людей без переписки.", "Find a conversation… finds public channels you are not in and people you never wrote to."),
                t("Ссылки Телемоста на чаты, сообщения и ответы открываются прямо в Мостике.", "Telemost links to chats, messages and replies open right in Mostik.")),
           "thread", t("Чат Телемоста в Мостике: справа открыт тред с четырьмя ответами", "A Telemost chat in Mostik with a thread of four replies open on the right"))}

    {block("unread", t("Непрочитанное под контролем", "Unread under control"),
           ul(t("Черта «Новые» показывает, откуда начинаются непрочитанные, а кнопка «N новых сообщений» ведёт к первому из них.", "The New line shows where unread messages start, and the N new messages button leads to the first one."),
              t("Открытый чат Мостик отмечает прочитанным или, как вы выберете в настройках, оставляет непрочитанным то, до чего вы не дошли.", "Mostik marks a chat you open as read or, as you choose in Preferences, leaves what you have not reached unread."),
              t("Каждый чат открывается таким, каким вы его оставили: тот же тред, то же место в ленте, тот же поиск.", "Each chat opens as you left it: the same thread, the same place in the feed, the same search."),
              t("Кнопка «Ещё непрочитанные» в списке чатов ведёт к беседам за краем экрана, красная к личным и упоминаниям.", "More unreads in the chat list leads to conversations off screen, red for direct messages and mentions."),
              t("Отметки о прочтении своих сообщений и «Кто прочитал» в группах.", "Read receipts on your messages and Who read it in groups.")))}

    {block("search", t("Поиск по всей организации", "Search across the organization"),
           f"<p>{t('Ctrl+K (⌘K на macOS) ищет сразу ваши чаты по названию, людей и сообщения во всех чатах организации на сервере. Фильтры: «Важные», «Мои» и по отправителю. Открытые каналы, в которых вас нет, находит «Найти беседу…» над списком чатов.', 'Ctrl+K (⌘K on macOS) finds your chats by name, and people and messages in all of the organization’s chats on the server, at once. Filters: Important, Mine and by sender. Public channels you are not in are found by Find a conversation above the chat list.')}</p>"
           f"<p>{t('Телемост ищет слова ровно в той форме, в которой их написали. Если так ничего не нашлось, Мостик ищет другие формы: по «крокодила» найдутся и «крокодилов».', 'Telemost searches words exactly in the form typed. When that finds nothing, Mostik looks for other forms of Russian and English words: «крокодила» also finds «крокодилов», “stories” finds “story”.')}</p>",
           "search", t("Поиск Ctrl+K по слову «релиз»: два чата и сообщения из разных чатов", "Ctrl+K search for “release”: two chats and messages from different chats"), flip=True)}

    {block("schedule", t("Сообщения и отложенная отправка", "Messages and send later"),
           ul(t("Форматирование видно сразу при наборе: жирный, курсив, код, блоки кода, ссылки.", "Formatting shows as you type: bold, italic, code, code blocks, links."),
              t("Ответ на сообщение и цитата выделенного фрагмента, совместимые с официальным клиентом.", "Replies and quotes of a selected fragment, compatible with the official client."),
              t("Правка, удаление, реакции, упоминания людей и каналов, отметка «Важное».", "Edit, delete, reactions, mentions of people and channels, the Important mark."),
              t("Отправка без звука или сразу важным; длинное сообщение уходит частями.", "Send silently or as important; a long message goes in parts."),
              t("Отправить позже: завтра в 9:00, в понедельник или в своё время. Телемост отправит сам, даже если Мостик закрыт.", "Send later: tomorrow at 9:00, on Monday or at your time. Telemost sends it even with Mostik closed.")),
           "schedule", t("Меню «Отправить позже» у кнопки отправки: завтра в 09:00, в понедельник в 09:00, своё время", "The Schedule for later menu by the Send button: tomorrow at 09:00, Monday at 09:00, custom time"))}

    {block("media", t("Файлы, картинки, голосовые и видео", "Files, images, voice and video"),
           ul(t("Файлы и картинки через «+», перетаскиванием или из буфера, с прогрессом и отменой каждого; до 10 файлов в сообщении.", "Files and images with +, drag and drop or paste, with progress and cancel for each; up to 10 files a message."),
              t("Файлы больше 50 МБ уходят через Яндекс Диск, как в официальном клиенте.", "Files over 50 MB go through Yandex Disk, as in the official client."),
              t("Голосовые: прослушивание и текст расшифровки.", "Voice messages: playback and the transcript."),
              t("Видео играет прямо в сообщении: кадр, длительность, перемотка.", "Videos play right in the message: a frame, the length, seeking."),
              t("Просмотр картинок с листанием, масштабом и поворотом; вкладка «Файлы» с файлами из сообщений чата и поиском по имени.", "An image viewer with paging, zoom and rotation; a Files tab with the files of the chat’s messages and search by name.")),
           "voice", t("Светлая тема «Мох»: голосовое сообщение Телемоста с расшифровкой", "The light Moss theme: a Telemost voice message with its transcript"), flip=True)}

    {block("status", t("Статусы и присутствие", "Statuses and presence"),
           ul(t("Готовые статусы со своими сроками: «На встрече» на час, «В дороге» на 30 минут, «В отпуске» до даты.", "Ready-made statuses with their terms: In a meeting for an hour, Commuting for 30 minutes, Vacationing until a date."),
              t("Статус до выбранных даты и времени, а в тексте видно, когда он пропадёт: «(до 15:30)».", "A status until a date and time you pick, and its text shows when it goes: “(until 15:30)”."),
              t("Недавние статусы под рукой. «Не беспокоить» общий с Телемостом.", "Recent statuses at hand. Do not disturb is shared with Telemost."),
              t("В боковой панели и в списке участников видно, кто в сети, отошёл или занят.", "The sidebar and the member list show who is online, away or busy.")),
           "status", t("Окно «Обновить статус»: текущий статус, предложения со сроками и «Очистить через»", "The Update your status window: the current status, suggestions with terms and Clear after"))}

    {block("notifications", t("Уведомления и трей", "Notifications and the tray"),
           ul(t("Обновления в реальном времени и системные уведомления; по клику открывается нужное сообщение.", "Real-time updates and system notifications; a click opens the message."),
              t("Счётчики непрочитанных у чатов, точка на значке в трее (красная при личных сообщениях и упоминаниях), на macOS их число в Dock. Чаты с уведомлениями «Только упоминания» считают лишь упоминания вас, выключенные не считаются.", "Unread counts on chats, a dot on the tray icon (red for direct messages and mentions), their number in the macOS Dock. Chats set to mentions only count mentions of you, chats with notifications off count nothing."),
              t("Режимы уведомлений чата, в том числе «только упоминания», и набор звуков.", "Per-chat notification modes, mentions only among them, and a choice of sounds."),
              t("Сворачивание в трей при закрытии окна на Linux и Windows.", "Minimize to the tray when the window is closed, on Linux and Windows.")))}

    {block("calls", t("Созвоны", "Calls"),
           ul(t("Встреча открывается в отдельном окне, а чат остаётся под рукой; входящий звонок с мелодией.", "A meeting opens in a separate window, the chat stays at hand; incoming calls ring."),
              t("На Windows и macOS 12+ это окно Мостика, на Linux окно браузера на Chromium без вкладок с временным профилем; входить заново не нужно. Если такое окно не открывается, встреча откроется в браузере по умолчанию, и там может понадобиться вход.", "On Windows and macOS 12+ it is a Mostik window, on Linux a Chromium-based browser window without tabs and with a throwaway profile; no second sign-in. If such a window cannot open, the meeting opens in the default browser, which may ask you to sign in."),
              t("«Пригласить» в окне созвона отправляет выбранным людям личное сообщение со ссылкой.", "Invite in the call window sends the people you pick a direct message with the link."),
              t("Идущий созвон виден внизу боковой панели, там же кнопка выхода из него.", "The ongoing call shows at the bottom of the sidebar, with a button to leave it.")))}

    {block("look", t("Оформление и горячие клавиши", "Look and keyboard shortcuts"),
           f"<p>{t('Темы Мостика «Сумерки» и «Мох» и пять классических; светлый, тёмный или как в системе. Плагин «Фоны чатов» рисует за сообщениями горы, лес или космос. Интерфейс на русском и английском, масштаб, 24-часовые часы, неделя с понедельника или воскресенья. Проверка орфографии на русском и английском со своим словарём.', 'Mostik’s Dusk and Moss themes and five classic ones; light, dark or as the system. The Chat backgrounds plugin draws mountains, a forest or space behind the messages. The interface in Russian and English, zoom, a 24-hour clock, weeks from Monday or Sunday. Spell checking in Russian and English with your own dictionary.')}</p>"
           f"<p>{t('Свои emoji в тексте и реакциях общие для всех в организации, кто пользуется Мостиком.', 'Custom emoji in text and reactions are shared by everyone in the organization who uses Mostik.')}</p>",
           "preferences", t("Настройки, «Оформление»: цветовой режим, темы Мостика и классические, значок в трее", "Preferences, Appearance: colour mode, Mostik and classic themes, the tray icon"), flip=True)}

    <section class="feature" id="keys">
      <h2>{t("Горячие клавиши", "Keyboard shortcuts")}</h2>
      <p class="section-lead">{t("Главное под рукой, без мыши. Сочетания можно переназначить в настройках, а для отправки выбрать Enter или Ctrl+Enter.", "The main things without a mouse. Shortcuts can be remapped in Preferences, and Send can be Enter or Ctrl+Enter.")}</p>
      <div class="table-wrap">
        <table class="keys">
          <thead><tr><th>Linux, Windows</th><th>macOS</th><th>{t("Действие", "Action")}</th></tr></thead>
          <tbody>
{key_rows}
          </tbody>
        </table>
      </div>
      <p class="note">{t("На Linux ссылка ещё и Ctrl+Shift+U, если его не занял метод ввода.", "On Linux, Ctrl+Shift+U also adds a link where the input method leaves it free.")}</p>
    </section>
  </div>
</div>'''
    name = t("Возможности", "Features")
    return document(p,
                    t("Возможности Мостика: треды, поиск, отложенная отправка, статусы, созвоны", "Mostik features: threads, search, send later, statuses, calls"),
                    t("Что умеет Мостик, клиент Яндекс Телемоста: треды сбоку, поиск по организации и формам слов, отложенная отправка, голосовые с расшифровкой, видео, статусы со сроком, уведомления, созвоны, темы и горячие клавиши.",
                      "What Mostik, a Yandex Telemost client, can do: threads beside the chat, organization-wide search with word forms, send later, voice transcripts, video, statuses with a term, notifications, calls, themes and shortcuts."),
                    hero, main, ld=[crumbs_ld(p, name)])


# ---------------------------------------------------------------- why

def why(p):
    t = p.t
    hero = page_hero(p, t("Мостик и Яндекс Телемост в браузере: сравнение", "Mostik and Yandex Telemost in a browser compared"),
                     t("Мостик не заменяет Телемост: он открывает те же чаты того же аккаунта. Коллегам ничего ставить не нужно, а вы получаете приложение, удобное для работы весь день.",
                       "Mostik does not replace Telemost: it opens the same chats of the same account. Colleagues need not install anything, and you get an app made for working in all day."))
    reasons = cards(p, [
        ("window", t("Своё окно, а не вкладка", "A window, not a tab"),
         t("Мостик не потеряется среди вкладок и не закроется вместе с браузером. Отметка непрочитанного на значке в трее, число в Dock на macOS, системные уведомления, сворачивание в трей.",
           "Mostik does not get lost among tabs or close with the browser. An unread mark on the tray icon, a count in the macOS Dock, system notifications, minimizing to the tray."), None, None),
        ("search", t("Поиск по формам слов", "Search by word forms"),
         t("Телемост находит слово только в той форме, в которой его ввели. Мостик, ничего не найдя, ищет другие формы: по «крокодила» найдутся и «крокодилов», по «stories» и «story».",
           "Telemost finds a word only in the form typed. When that finds nothing, Mostik looks for other forms of Russian and English words: “stories” finds “story”."), None, None),
        ("inbox", t("Непрочитанное не теряется", "Unread is never lost"),
         t("Черта «Новые», переход к первому непрочитанному, «Ещё непрочитанные» в списке, и каждый чат с тредом открывается там, где вы его оставили.",
           "The New line, a jump to the first unread, More unreads in the list, and every chat with its thread opens where you left it."), None, None),
        ("palette", t("Современный дизайн", "A modern design"),
         t("Каждый экран продуман: спокойные цвета, читаемый текст, всё важное под рукой. Семь тем, светлый и тёмный режим, фоны чатов. Привыкать не придётся.",
           "Every screen is thought through: calm colours, readable text, the important things at hand. Seven themes, light and dark modes, chat backdrops. Nothing to get used to."), None, None),
        ("bot", t("Плагины и ИИ-агенты", "Plugins and AI agents"),
         t("Слэш-команды, пункты меню, свои настройки и инструменты MCP для Claude Code, Codex, Cursor. В песочнице и только с вашего разрешения.",
           "Slash commands, menu items, settings and MCP tools for Claude Code, Codex, Cursor. Sandboxed and only with your permission."), p.href("plugins/"), None),
        ("smile", t("Свои emoji", "Custom emoji"),
         t("Добавьте emoji команды: их видят в тексте и реакциях все в организации, кто пользуется Мостиком.",
           "Add your team’s emoji: everyone in the organization who uses Mostik sees them in text and reactions."), None, None),
        ("link", t("Честные ссылки", "Honest links"),
         t("Если подпись ссылки похожа на другой адрес, рядом виден настоящий сайт, а ссылка на встречу с чужой подписью откроется только после подтверждения.",
           "When a link’s text looks like another address, the real site shows beside it, and a meeting link with a different text opens only after you confirm."), None, None),
        ("shield", t("Открытый код, данные у вас", "Open source, your data stays yours"),
         t("Своих серверов у Мостика нет: он ходит только к Яндексу и к GitHub за обновлениями и плагинами. Сессия в системном хранилище паролей, код открыт под MIT.",
           "Mostik has no servers of its own: it talks only to Yandex, and to GitHub for updates and plugins. The session is in the system password store, the code is open under MIT."), None, None),
    ], "features four")

    Y = f'<span class="yes">{t("Да", "Yes")}</span>'
    N = f'<span class="no">{t("Нет", "No")}</span>'
    P = lambda s: f'<span class="part">{s}</span>'
    rows = [
        (t("Отдельное окно, отметка непрочитанного в трее или Dock", "A separate window, an unread mark in the tray or Dock"), Y, t("Вкладка браузера", "A browser tab")),
        (t("Сворачивание в трей при закрытии окна", "Minimize to the tray on close"), Y + f'<small>{t("Linux и Windows", "Linux and Windows")}</small>', N),
        (t("Поиск по другим формам слова", "Search by other word forms"), Y + f'<small>{t("если по написанию ничего нет", "when the words as typed find nothing")}</small>', N + f'<small>{t("слова ищутся как написаны", "words as typed only")}</small>'),
        (t("Плагины и инструменты для ИИ-агентов (MCP)", "Plugins and tools for AI agents (MCP)"), Y, N),
        (t("Свои emoji в тексте и реакциях", "Custom emoji in text and reactions"), Y + f'<small>{t("видны пользователям Мостика", "seen by Mostik users")}</small>', N),
        (t("Открытый исходный код", "Open source"), Y + "<small>MIT</small>", N),
        (t("Треды, реакции, упоминания, «Важное», правка", "Threads, reactions, mentions, Important, editing"), Y, Y),
        (t("Отложенная отправка", "Send later"), Y, Y),
        (t("Голосовые сообщения", "Voice messages"), P(t("Прослушивание и расшифровка", "Playback and transcript")) + f'<small>{t("записывать пока нельзя", "no recording yet")}</small>', Y),
        (t("Опросы", "Polls"), P(t("Пока нет", "Not yet")), Y),
        (t("Превью ссылок", "Link previews"), P(t("Пока нет", "Not yet")), Y),
        (t("Карточки и кнопки ботов", "Bot cards and buttons"), P(t("Пока нет", "Not yet")), Y),
    ]
    table = "\n".join(f"<tr><th scope=\"row\">{a}</th><td>{b}</td><td>{c}</td></tr>" for a, b, c in rows)

    main = f'''<section>
  <div class="wrap">
    <h2>{t("Что даёт Мостик", "What Mostik gives you")}</h2>
    <p class="section-lead">{t("Восемь причин держать Телемост в отдельном приложении.", "Eight reasons to keep Telemost in an app of its own.")}</p>
      {reasons}
  </div>
</section>

<section class="alt" id="compare">
  <div class="wrap">
    <h2>{t("Сравнение по пунктам", "Side by side")}</h2>
    <p class="section-lead">{t("Честно, в том числе о том, чего в Мостике пока нет. Сравнение с веб-версией Телемоста, декабрь 2026.",
                              "Honestly, including what Mostik does not have yet. Compared with the Telemost web client, December 2026.")}</p>
    <div class="table-wrap">
      <table>
        <thead><tr><th scope="col">{t("Возможность", "Feature")}</th><th scope="col">{t("Мостик", "Mostik")}</th><th scope="col">{t("Телемост в браузере", "Telemost in a browser")}</th></tr></thead>
        <tbody>
{table}
        </tbody>
      </table>
    </div>
    <p class="note">{t("Нашли неточность или ждёте чего-то из «Пока нет»? Напишите в", "Spotted a mistake or waiting for something not there yet? Tell us in")} <a href="{GH}/issues">Issues</a>.</p>
  </div>
</section>

<section id="together">
  <div class="wrap">
    <h2>{t("Вместе с Телемостом", "Together with Telemost")}</h2>
    <div class="cols">
    <section>
      <h3>{t("Работает вместе с Телемостом", "Works alongside Telemost")}</h3>
      <p>{t("Тот же аккаунт и те же чаты. Ответы и цитаты из Мостика выглядят в официальном клиенте как родные, прочтения, разделы и «Не беспокоить» общие. Можно держать Мостик на компьютере и Телемост на телефоне.",
            "The same account and the same chats. Replies and quotes from Mostik look native in the official client; reads, sections and Do not disturb are shared. Keep Mostik on your computer and Telemost on your phone.")}</p>
    </section>
    <section>
      <h3>{t("Вход как обычно", "Sign in as usual")}</h3>
      <p>{t("Через Яндекс ID на странице Яндекса, в том числе через корпоративный SSO. Пароль Мостик не видит и не хранит.",
            "With Yandex ID on Yandex’s own page, corporate SSO included. Mostik never sees or keeps your password.")}</p>
    </section>
    <section>
      <h3>{t("Кому подойдёт", "Who it is for")}</h3>
      <p>{t("Тем, кто весь день в чатах Телемоста; тем, кому важен удобный и красивый инструмент; пользователям Linux; тем, кто хочет подключить ИИ-агентов к рабочей переписке.",
            "People who spend the day in Telemost chats; people who care for a handy, good-looking tool; Linux users; anyone who wants AI agents to work with their team chats.")}</p>
    </section>
  </div>
  </div>
</section>'''
    name = t("Почему Мостик", "Why Mostik")
    return document(p,
                    t("Мостик или веб-версия Телемоста: чем отличается клиент для компьютера", "Mostik or the Telemost web client: what the desktop client adds"),
                    t("Чем Мостик отличается от Яндекс Телемоста в браузере: отдельное окно и трей, поиск по формам слов, плагины и ИИ-агенты, свои emoji, открытый код. Честное сравнение по пунктам.",
                      "How Mostik differs from Yandex Telemost in a browser: its own window and tray, search by word forms, plugins and AI agents, custom emoji, open source. An honest side-by-side comparison."),
                    hero, main, ld=[crumbs_ld(p, name)])


# ---------------------------------------------------------------- plugins

def plugins(p):
    t = p.t
    hero = page_hero(p, t("Плагины Мостика и ИИ-агенты в чатах Телемоста", "Mostik plugins and AI agents in Telemost chats"),
                     t("Плагины добавляют в Мостик слэш-команды, фоны чатов, пункты меню сообщения, свой чат и инструменты для ИИ-агентов. Они работают в песочнице WebAssembly и получают только то, что вы разрешили.",
                       "Plugins add slash commands, chat backdrops, message menu items, a chat of their own and tools for AI agents to Mostik. They run in a WebAssembly sandbox and get only what you allow."))
    can = cards(p, [
        ("code", t("Слэш-команды", "Slash commands"), t("<code>/hello</code> в начале сообщения: плагин предложит текст над полем ввода, а вставить его или нет, решаете вы.", "<code>/hello</code> at the start of a message: the plugin offers text above the field, and you decide whether to insert it."), None, None),
        ("chats", t("Меню сообщения", "Message menu"), t("Свои пункты в меню сообщения: перевести, разобрать, сохранить в задачу.", "Items of its own in the message menu: translate, summarize, file as a task."), None, None),
        ("inbox", t("Свой чат с кнопками", "A chat with buttons"), t("Плагин пишет в свой чат в Мостике, с кнопками в сообщениях. Этот чат хранится только на вашем компьютере, но плагин с доступом к ИИ-агентам передаёт написанное там агенту и его провайдеру.", "A plugin writes to its own chat in Mostik, with buttons in its messages. That chat is kept on your computer only, but a plugin with access to AI agents passes what you write there to the agent and its provider."), None, None),
        ("clock", t("По расписанию", "On a schedule"), t("Плагин может запускаться сам в выбранное время, пока Мостик открыт: напомнить, собрать сводку.", "A plugin may run by itself at times it picks while Mostik is open: a reminder, a digest."), None, None),
        ("bot", t("Инструменты для ИИ", "Tools for AI"), t("Мостик работает как сервер MCP: агенты на вашем компьютере вызывают инструменты плагинов.", "Mostik works as an MCP server: agents on your computer call the plugins’ tools."), None, None),
        ("smile", t("Фоны и вид сообщений", "Backdrops and message looks"), t(f'Плагин может рисовать фон чата и менять вид сообщений. Готовый: <a href="{BACKGROUNDS}">«Фоны чатов»</a> с горами, лесом, космосом и снегом.', f'A plugin can draw what is behind a chat and change how messages look. A ready one is <a href="{BACKGROUNDS}">Chat backgrounds</a> with mountains, a forest, space and snow.'), None, None),
        ("palette", t("Свои настройки", "Settings of its own"), t("Переключатели и выбор значений в разделе плагина в настройках Мостика.", "Switches and choices in the plugin’s section of Mostik’s Preferences."), None, None),
    ])
    tools = [
        ("list_sources", t("какие чаты доступны", "which chats are allowed")),
        ("search_messages", t("поиск сообщений", "search messages")),
        ("find_discussions", t("поиск обсуждений по теме", "find discussions on a subject")),
        ("read_discussion, read_chat", t("чтение обсуждения и чата подряд", "read a discussion or a chat in order")),
        ("read_file", t("чтение текстовых файлов из сообщений", "read text files of messages")),
        ("statement_history, trace_artifact", t("кто что говорил, где упоминалась задача, ссылка или файл", "who said what, where a task, link or file came up")),
        ("open_questions, waiting_for_me", t("вопросы без ответа и что ждёт вашего ответа", "unanswered questions and what waits for your answer")),
        ("check_evidence", t("проверка цитаты: есть ли сообщение, дословна ли цитата, тот ли автор", "check a quote: the message is there, the quote is word for word, the author is right")),
        ("list_participants", t("кто в чате", "who is in a chat")),
        ("request_access", t("запрос доступа к чатам: агент объясняет, что ищет и зачем", "ask for access to chats: the agent says what it looks for and why")),
        ("wait_for_messages", t("ожидание новых сообщений", "wait for new messages")),
        ("send_message, draft_message", t("сообщение от вашего имени или черновик, только где вы разрешили", "a message in your name or a draft, only where you allow it")),
        ("collect_requirements, watch_chats", t("не инструменты, а готовые сценарии MCP (prompts): собрать требования к задаче, следить за чатами", "not tools but ready-made MCP prompts: gather a task’s requirements, watch chats")),
    ]
    tool_rows = "\n".join(f"<tr><td><code>{a}</code></td><td>{b}</td></tr>" for a, b in tools)

    main = f'''<section>
  <div class="wrap">
    <h2>{t("Что умеют плагины", "What plugins can do")}</h2>
      {can}
  </div>
</section>

<section class="alt" id="mcp">
  <div class="wrap split">
    <div>
      <h2>{t("MCP для агентов", "MCP for agents")}</h2>
      <p>{t("Официальный плагин из каталога Мостика. ИИ-агенты (Claude Code, Codex, Cursor и другие клиенты MCP) читают разрешённые вами чаты Телемоста и текстовые файлы в них, ждут новых сообщений, собирают требования к задачам и пишут от вашего имени там, где вы разрешили.",
            "The official plugin from Mostik’s catalog. AI agents (Claude Code, Codex, Cursor and other MCP clients) read the Telemost chats you allow and the text files in them, wait for new messages, gather a task’s requirements and write in your name where you allow it.")}</p>
      <ol>
        <li>{t("В Мостике: «Настройки» → «Плагины» → «Каталог плагинов», установите «MCP для агентов».", "In Mostik: Preferences → Plugins → Plugin catalog, install MCP for agents.")}</li>
        <li>{t("На странице плагина откройте «Доступ к чатам» и выберите чаты и срок.", "On the plugin’s page open Chat access and pick the chats and a term.")}</li>
        <li>{t("Там же «Как подключить агента»: команда или настройки JSON для вашего клиента MCP.", "Then How to connect an agent: a command or JSON settings for your MCP client.")}</li>
      </ol>
      <p><a class="more" href="{MCP}">{t("Плагин на GitHub", "The plugin on GitHub")} →</a></p>
    </div>
    {p.shot("plugin-tools", t("Страница плагина «MCP для агентов»: инструменты для ИИ-агентов, каждый со своим переключателем", "The MCP for agents plugin page: tools for AI agents, each with its own switch"), half=True)}
  </div>
  <section class="wrap after">
    <h3>{t("Инструменты и сценарии", "Tools and prompts")}</h3>
    <div class="table-wrap">
      <table>
        <tbody>
{tool_rows}
        </tbody>
      </table>
    </div>
  </section>
</section>

<section id="control">
  <div class="wrap">
    <h2>{t("Вы решаете, что можно агенту", "You decide what an agent may do")}</h2>
    <div class="cols two">
      <section><h3>{t("Впустить или нет", "Let it in or not")}</h3><p>{t("При первом обращении агента Мостик спрашивает, пускать ли его, и показывает, какая программа его запустила, если это удаётся узнать. Разрешение даётся на одно подключение и не дольше 8 часов.", "At an agent’s first call Mostik asks whether to let it in and shows the program that started it, when it can tell. A permission covers one connection, 8 hours at most.")}</p></section>
      <section><h3>{t("Только нужные чаты", "Only the chats you pick")}</h3><p>{t("Агент видит только чаты, к которым вы дали доступ, на выбранный срок или бессрочно. Попросить доступ он может, сказав, что ищет и зачем; выдать или отказать решаете вы.", "An agent sees only the chats you granted, for the term you chose or for good. It may ask for access, saying what it looks for and why; you grant it or refuse.")}</p></section>
      <section><h3>{t("Сообщения с вашего согласия", "Messages with your consent")}</h3><p>{t("В режиме «спрашивать каждый раз» вы видите каждое сообщение до отправки. Можно разрешить писать и без вопросов. Сообщения агента начинаются с заданной вами метки (сначала «AI:»), никого не упоминают и ограничены на все плагины вместе: 5 в минуту, 30 в час, 100 в сутки.", "With asking each time you see each message before it goes. Writing without asking can be allowed too. An agent’s messages start with the label you set (“AI:” at first), mention nobody and are limited for all plugins together: 5 a minute, 30 an hour, 100 a day.")}</p></section>
      <section><h3>{t("Каждый инструмент отдельно", "Each tool on its own")}</h3><p>{t("Выключенный инструмент агент не видит и вызвать не может. Общий лимит запросов к Телемосту бережёт аккаунт, а журнал показывает, что делали плагины, без текста сообщений.", "An agent cannot see or call a tool that is off. A shared limit on requests to Telemost protects the account, and a log shows what plugins did, without message text.")}</p></section>
    </div>
  </div>
</section>

<section class="alt" id="safety">
  <div class="wrap split flip">
    <div>
      <h2>{t("Безопасность", "Safety")}</h2>
      <ul>
        <li>{t("Песочница WebAssembly: ни файлов, ни сети, ни часов, ни переменных окружения, только две функции Мостика. Каждый вызов в новом экземпляре, 3 секунды и 64 МБ.", "A WebAssembly sandbox: no files, network, clock or environment, only Mostik’s two host functions. Each call in a fresh instance, 3 seconds and 64 MB.")}</li>
        <li>{t("Перед установкой окно системы показывает, что плагин сможет; ответ «ничего не давать» стоит первым.", "Before installing, a system window shows what the plugin will be able to do; the answer that gives nothing comes first.")}</li>
        <li>{t("Мостик помнит хеш одобренного модуля и проверяет его перед каждым запуском. Подписанный плагин заменит только модуль, подписанный тем же ключом издателя.", "Mostik keeps the hash of the module you approved and checks it before each run. A signed plugin is replaced only by a module signed by the same publisher.")}</li>
        <li>{t("Каталог подписан ключом, встроенным в Мостик; отозванный каталогом плагин выключается и не включится, пока отзыв в силе.", "The catalog is signed with a key built into Mostik; a plugin the catalog withdraws is turned off and stays off while withdrawn.")}</li>
        <li>{t("Плагины не видят друг друга, а запуск с <code>--safe-mode</code> не загружает ни одного.", "Plugins cannot see each other, and starting with <code>--safe-mode</code> loads none.")}</li>
      </ul>
    </div>
    {p.shot("plugins", t("Настройки, «Плагины»: карточка установленного плагина и каталог проверенных плагинов", "Preferences, Plugins: the installed plugin’s card and the catalog of reviewed plugins"), half=True)}
  </div>
</section>

<section id="develop">
  <div class="wrap"><div class="prose">
    <h2>{t("Свой плагин", "Write your own")}</h2>
    <p>{t("Плагин это модуль WebAssembly с манифестом: что он умеет и какие разрешения просит. Проще всего начать на Rust с крейта <code>mostik-plugin-api</code> и примера <code>examples/plugins/hello</code>.",
          "A plugin is a WebAssembly module with a manifest: what it does and which permissions it asks for. The easiest start is Rust with the <code>mostik-plugin-api</code> crate and the <code>examples/plugins/hello</code> example.")}</p>
    <pre><code>[lib]
crate-type = ["cdylib"]

[dependencies]
mostik-plugin-api = {{ git = "https://github.com/mostik-dev/Mostik", features = ["guest"] }}</code></pre>
    <pre><code>rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown</code></pre>
    <p>{t("Установка своей сборки: «Настройки» → «Плагины» → «Установить из файла…». Чтобы плагин попал в каталог, предложите его в", "Install your build: Preferences → Plugins → Install from file…. To get a plugin into the catalog, propose it in")} <a href="{CATALOG}">mostik-catalog</a>.</p>
    <p><a class="more" href="{PLUGIN_DOCS}">{t("Документация по плагинам", "Plugin documentation")} →</a></p>
  </div></div>
</section>'''
    name = t("Плагины и ИИ", "Plugins & AI")
    return document(p,
                    t("Плагины Мостика и ИИ-агенты: MCP для Claude Code, Codex и Cursor в чатах Телемоста", "Mostik plugins and AI agents: MCP for Claude Code, Codex and Cursor in Telemost chats"),
                    t("Плагины Мостика на WebAssembly: слэш-команды, меню сообщения, свой чат и инструменты MCP, через которые Claude Code, Codex и Cursor читают разрешённые чаты Яндекс Телемоста и пишут с вашего согласия.",
                      "Mostik’s WebAssembly plugins: slash commands, message menu items, a chat of their own and MCP tools through which Claude Code, Codex and Cursor read the Yandex Telemost chats you allow and write with your consent."),
                    hero, main, ld=[crumbs_ld(p, name)])


# ---------------------------------------------------------------- download

def download(p):
    t = p.t
    hero = page_hero(p, t("Скачать Мостик для Linux, Windows и macOS", "Download Mostik for Linux, Windows and macOS"),
                     t("Бесплатный клиент Яндекс Телемоста. Сборки лежат в релизах на GitHub, обновления ставятся из самого приложения.",
                       "A free Yandex Telemost client. Builds are in the GitHub releases; updates install from the app itself."))
    hero = hero.replace("\n  </div></div>", f'''
    <p class="hero-note">{p.version()}<a href="{LATEST}">{t("Все файлы релиза", "All release files")}</a></p>
  </div></div>''', 1)
    main = f'''<section id="files">
  <div class="wrap">
    <h2>{t("Файлы для вашей системы", "Files for your system")}</h2>
    {download_table(p)}
  </div>
</section>

<div class="body alt">
  <div class="wrap">
    <div class="install">
      <section id="linux">
        <h2>Linux</h2>
        <p class="for"><b>Debian, Ubuntu, Linux Mint</b></p>
        <pre><code>sudo wget -O /usr/share/keyrings/mostik.asc {PACKAGES}/mostik.asc
sudo wget -O /etc/apt/sources.list.d/mostik.sources {PACKAGES}/mostik.sources
sudo apt update && sudo apt install mostik</code></pre>
        <p class="for"><b>Fedora</b></p>
        <pre><code>sudo curl -fLo /etc/yum.repos.d/mostik.repo {PACKAGES}/mostik.repo
sudo dnf install mostik</code></pre>
        <p class="for"><b>openSUSE Tumbleweed</b></p>
        <pre><code>sudo zypper addrepo {PACKAGES}/mostik.repo
sudo zypper install mostik</code></pre>
        <p class="note">{t("Скачанные файлы deb и rpm подключат репозиторий сами, и Мостик будет обновляться вместе с системой.", "The deb and rpm files add the repository by themselves, and Mostik updates with the system.")}</p>
        <p class="for"><b>{t("Arch и другие: AppImage", "Arch and others: AppImage")}</b></p>
        <pre><code>chmod +x Mostik_linux_amd64.AppImage
./Mostik_linux_amd64.AppImage</code></pre>
        <p class="note">{t("Нужна glibc 2.39 или новее, для старой есть AppImage legacy. На Arch Linux поставьте пакет <code>fuse3</code>.", "Needs glibc 2.39 or newer; for an older one there is AppImage legacy. On Arch Linux install <code>fuse3</code>.")}</p>
        <p class="note">{t("Созвоны открываются в окне установленного браузера на Chromium (Chromium, Google Chrome, Яндекс Браузер, Edge, Brave, Vivaldi) без вкладок и с временным профилем; без такого браузера в браузере по умолчанию.", "Calls open in a window of an installed Chromium-based browser (Chromium, Google Chrome, Yandex Browser, Edge, Brave, Vivaldi) without tabs and with a throwaway profile; without one, in the default browser.")}</p>
      </section>
      <section id="windows">
        <h2>Windows</h2>
        <p>{t("Скачайте", "Download")} <a href="{DL["windows"]}">Mostik_windows_x64-setup.exe</a> {t("и запустите. Мостик ставится для текущего пользователя, права администратора не нужны.", "and run it. Mostik installs for the current user, no administrator rights needed.")}</p>
        <p class="note">{t("Windows 10 и 11, x64. Если SmartScreen предупредит о неизвестном издателе, нажмите «Подробнее», затем «Выполнить в любом случае».", "Windows 10 and 11, x64. If SmartScreen warns about an unknown publisher, click More info, then Run anyway.")}</p>
      </section>
      <section id="macos">
        <h2>macOS</h2>
        <p>{t("Скачайте", "Download")} <a href="{DL["macos"]}">Mostik_macos_aarch64.dmg</a> {t("и перетащите Мостик в «Программы».", "and drag Mostik to Applications.")}</p>
        <p class="note">{t("Для Mac на Apple Silicon (M1 и новее). Сборка не заверена Apple, поэтому при первом запуске macOS попросит подтверждения: разрешите открыть Мостик в разделе «Конфиденциальность и безопасность» системных настроек.", "For Macs with Apple Silicon (M1 and newer). The build is not notarized by Apple, so on first launch macOS asks you to confirm: allow Mostik in Privacy & Security in System Settings.")}</p>
      </section>
    </div>
    <div class="cols">
      <section class="prose">
        <h2>{t("Обновления", "Updates")}</h2>
        <p>{t("Мостик проверяет новые версии на GitHub при запуске и раз в 4 часа. Когда выходит обновление, в верхней панели появляется кнопка «Обновить»; без вашего клика ничего не устанавливается. Обновления подписаны, и Мостик проверяет подпись перед установкой. Проверку можно выключить в настройках.",
              "Mostik checks GitHub for new versions at start and every 4 hours. When one comes out, an Update button appears in the top bar; nothing installs without your click. Updates are signed, and Mostik checks the signature before installing. The check can be turned off in Preferences.")}</p>
      </section>
      <section class="prose">
        <h2>{t("Первый запуск", "First start")}</h2>
        <p>{t("Нажмите «Войти»: откроется страница Яндекс ID, где можно войти и через корпоративный SSO. После входа появятся ваши чаты, разделы и статусы.",
              "Click Sign in: the Yandex ID page opens, corporate SSO included. After that your chats, sections and statuses appear.")}</p>
      </section>
    </div>
  </div>
</div>

<section id="build">
  <div class="wrap"><div class="prose">
    <h2>{t("Сборка из исходников", "Building from source")}</h2>
    <p>{t("Мостик написан на Rust (Tauri 2 и Leptos). Нужны Rust 1.94+, цель <code>wasm32-unknown-unknown</code>, <code>wasm-bindgen-cli</code> той же версии, что в <code>Cargo.lock</code>, и <code>tauri-cli</code> 2; на Linux ещё WebKitGTK 4.1, AppIndicator, librsvg и ALSA (на Debian и Ubuntu <code>libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev</code>).",
          "Mostik is written in Rust (Tauri 2 and Leptos). You need Rust 1.94+, the <code>wasm32-unknown-unknown</code> target, <code>wasm-bindgen-cli</code> of the version in <code>Cargo.lock</code> and <code>tauri-cli</code> 2; on Linux also WebKitGTK 4.1, AppIndicator, librsvg and ALSA (on Debian and Ubuntu <code>libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev</code>).")}</p>
    <pre><code>git clone https://github.com/mostik-dev/Mostik.git && cd Mostik
scripts/ui.sh serve            # {t("интерфейс в браузере на демо-данных", "the interface in a browser on demo data")}
cargo tauri dev --no-dev-server
cargo tauri build              # {t("AppImage на Linux, установщик на Windows", "an AppImage on Linux, an installer on Windows")}
cargo tauri build --bundles app,dmg   # {t(".app и DMG на macOS", ".app and DMG on macOS")}</code></pre>
    <p><a class="more" href="{GH}/blob/main/README.md">{t("Подробно в README", "Details in the README")} →</a></p>
  </div></div>
</section>'''
    name = t("Скачать", "Download")
    return document(p,
                    t("Скачать Мостик для Linux, Windows и macOS: установка клиента Телемоста", "Download Mostik for Linux, Windows and macOS: installing the Telemost client"),
                    t("Скачайте Мостик, клиент Яндекс Телемоста: deb, rpm и AppImage для Linux, установщик для Windows 10 и 11, DMG для Mac на Apple Silicon. Установка через apt и dnf, обновления и сборка из исходников.",
                      "Download Mostik, a Yandex Telemost client: deb, rpm and AppImage for Linux, an installer for Windows 10 and 11, a DMG for Apple Silicon Macs. Installing with apt and dnf, updates and building from source."),
                    hero, main, ld=[crumbs_ld(p, name)])


# ---------------------------------------------------------------- faq

def faq(p):
    t = p.t
    hero = page_hero(p, t("Вопросы и ответы о Мостике", "Questions and answers about Mostik"),
                     t("Коротко о том, что такое Мостик, как он работает с Телемостом, где хранит данные и как работают плагины.",
                       "In short: what Mostik is, how it works with Telemost, where it keeps data and how plugins work."))
    groups = [
        (t("О Мостике", "About Mostik"), [
            (t("Это официальное приложение Яндекса?", "Is this an official Yandex app?"),
             t("Нет. Мостик не связан с ООО «Яндекс» и не поддерживается им. Он работает через недокументированный протокол веб-клиента Телемоста. Если Яндекс его изменит, Мостик может на время перестать работать; исправления выходят как обычные обновления и ставятся кнопкой «Обновить», в том числе с экрана входа.",
               "No. Mostik is not affiliated with or supported by Yandex. It uses the undocumented protocol of the Telemost web client. If Yandex changes it, Mostik may stop working for a while; fixes come as ordinary updates installed with the Update button, from the sign-in screen too.")),
            (t("Сколько стоит Мостик?", "How much does Mostik cost?"),
             t("Нисколько. Это программа с открытым кодом под лицензией MIT.", "Nothing. It is open-source software under the MIT license.")),
            (t("Нужно ли коллегам ставить Мостик?", "Do my colleagues need Mostik?"),
             t("Нет. Мостик работает с теми же чатами, что и Телемост: коллеги видят ваши сообщения, ответы и реакции как обычно. Только свои emoji видны лишь тем, у кого тоже Мостик.",
               "No. Mostik works with the same chats as Telemost: colleagues see your messages, replies and reactions as usual. Only custom emoji are seen just by those who use Mostik too.")),
            (t("Чем Мостик лучше веб-версии?", "How is Mostik better than the web client?"),
             t(f'Своё окно и трей, поиск по формам слов, черта «Новые» и чаты, которые открываются там, где вы их оставили, современный дизайн с темами, плагины и ИИ-агенты. Подробно и честно на странице <a href="{p.href("why/")}">сравнения</a>.',
               f'Its own window and tray, search by word forms, the New line and chats that open where you left them, a modern design with themes, plugins and AI agents. In detail, honestly, on the <a href="{p.href("why/")}">comparison page</a>.')),
            (t("На каких языках интерфейс?", "What languages is the interface in?"),
             t("На русском и английском; язык меняется в настройках.", "Russian and English; switch in Preferences.")),
        ]),
        (t("Вход и данные", "Sign-in and data"), [
            (t("Как войти? Работает ли корпоративный SSO?", "How do I sign in? Does corporate SSO work?"),
             t("Через Яндекс ID на странице Яндекса в окне приложения, в том числе через корпоративный SSO. Пароль Мостик не видит и не хранит.",
               "With Yandex ID on Yandex’s page in the app window, corporate SSO included. Mostik never sees or keeps the password.")),
            (t("Где Мостик хранит данные?", "Where does Mostik keep data?"),
             t("Cookie сессии лежат в системном хранилище паролей, а на время созвона ещё в профиле окна созвона, который удаляется после звонка. «Выйти» завершает сессию Яндекс ID и удаляет данные аккаунта с компьютера; скачанные вами файлы остаются.",
               "Session cookies are in the system password store, and during a call also in the call window’s profile, which is deleted afterwards. Sign out ends the Yandex ID session and removes the account’s data from the computer; files you downloaded stay.")),
            (t("Куда Мостик обращается в сети?", "What does Mostik connect to?"),
             t("Только к серверам Яндекса и к GitHub за обновлениями, каталогом плагинов и самими плагинами. Своих серверов у Мостика нет, статистику он не собирает.",
               "Only Yandex servers, and GitHub for updates, the plugin catalog and the plugins. Mostik has no servers of its own and collects no statistics.")),
        ]),
        (t("Работа", "Using it"), [
            (t("Как работают созвоны?", "How do calls work?"),
             t("На Windows и macOS 12+ встреча открывается в отдельном окне Мостика. На Linux в окне установленного браузера на Chromium без вкладок, с временным профилем, который удаляется после звонка; без такого браузера в браузере по умолчанию. В окне Мостика и в браузере на Chromium входить заново не нужно, а в браузере по умолчанию может понадобиться вход.",
               "On Windows and macOS 12+ a meeting opens in a separate Mostik window. On Linux in a window of an installed Chromium-based browser without tabs, with a throwaway profile deleted after the call; without one, in the default browser. A Mostik or Chromium window needs no second sign-in; the default browser may ask you to sign in.")),
            (t("Будут ли уведомления, если окно закрыто?", "Will I get notifications with the window closed?"),
             t("Да, если включить в «Оформлении» сворачивание в трей при закрытии окна (Linux и Windows): Мостик останется в трее, а точка на значке покажет непрочитанное. На macOS приложение остаётся в Dock.",
               "Yes, with Minimize to the tray on close in Appearance (Linux and Windows): Mostik stays in the tray, and a dot on its icon shows unread messages. On macOS the app stays in the Dock.")),
            (t("Можно ли переназначить горячие клавиши?", "Can I remap shortcuts?"),
             t(f'Да, в настройках. Список сочетаний по умолчанию на странице <a href="{p.href("features/")}#keys">возможностей</a>.',
               f'Yes, in Preferences. The default list is on the <a href="{p.href("features/")}#keys">features page</a>.')),
            (t("Есть ли версия для Mac на Intel, Linux на ARM или телефона?", "Is there a version for Intel Macs, ARM Linux or phones?"),
             t("Нет. Сборки выходят для Linux x86-64, Windows x64 и Mac на Apple Silicon. На телефоне пользуйтесь официальным Телемостом: он работает с теми же чатами.",
               "No. Builds are for Linux x86-64, Windows x64 and Apple Silicon Macs. On a phone use the official Telemost: it works with the same chats.")),
        ]),
        (t("Плагины и ИИ", "Plugins and AI"), [
            (t("Безопасны ли плагины?", "Are plugins safe?"),
             t(f'Плагин работает в песочнице WebAssembly без доступа к файлам, сети и вашей сессии и получает только разрешения, которые вы одобрили. Мостик проверяет хеш модуля перед каждым запуском, а каталог подписан. Подробно на странице <a href="{p.href("plugins/")}#safety">плагинов</a>.',
               f'A plugin runs in a WebAssembly sandbox with no access to files, the network or your session, and gets only the permissions you approved. Mostik checks the module’s hash before each run, and the catalog is signed. Details on the <a href="{p.href("plugins/")}#safety">plugins page</a>.')),
            (t("Какие ИИ-агенты можно подключить?", "Which AI agents can I connect?"),
             t("Любой клиент MCP на вашем компьютере, который запускает серверы через stdio: Claude Code, Codex, Cursor и другие. Команду или настройки JSON для подключения показывает страница плагина «MCP для агентов».",
               "Any MCP client on your computer that starts servers over stdio: Claude Code, Codex, Cursor and others. The MCP for agents plugin’s page shows the command or JSON settings to connect.")),
            (t("Может ли агент написать что-то от моего имени без спроса?", "Can an agent write in my name without asking?"),
             t("Только там, где вы сами разрешили писать без вопросов. По умолчанию каждое сообщение агента вы видите до отправки, а сообщения агентов начинаются с метки и ограничены по числу.",
               "Only where you yourself allowed writing without asking. By default you see each agent message before it goes, and agents’ messages start with a label and are limited in number.")),
        ]),
        (t("Помощь", "Help"), [
            (t("Как сообщить об ошибке или предложить идею?", "How do I report a bug or suggest an idea?"),
             t(f'Проще всего через «Сообщить об ошибке» в меню профиля: Мостик откроет на GitHub новый issue, где уже указаны версия и система. Можно написать и напрямую в <a href="{GH}/issues">Issues</a>.',
               f'The easiest way is Report a bug in the profile menu: Mostik opens a new GitHub issue with the version and system filled in. Or write in <a href="{GH}/issues">Issues</a> directly.')),
            (t("Можно ли собрать Мостик из исходников?", "Can I build Mostik from source?"),
             t(f'Да. Он написан на Rust (Tauri 2 и Leptos); как собрать, описано на странице <a href="{p.href("download/")}#build">установки</a> и в <a href="{GH}/blob/main/README.md">README</a>.',
               f'Yes. It is written in Rust (Tauri 2 and Leptos); see the <a href="{p.href("download/")}#build">download page</a> and the <a href="{GH}/blob/main/README.md">README</a>.')),
        ]),
    ]
    parts = []
    qa = []
    for title, items in groups:
        parts.append(f"      <section>\n      <h2>{title}</h2>")
        for q, a in items:
            parts.append(f"      <details>\n        <summary>{q}</summary>\n        <p>{a}</p>\n      </details>")
            qa.append({"@type": "Question", "name": q, "acceptedAnswer": {"@type": "Answer", "text": a}})
        parts.append("      </section>")
    main = f'''<div class="body">
  <div class="wrap"><div class="faq">
{chr(10).join(parts)}
  </div></div>
</div>'''
    faq_ld = {"@context": "https://schema.org", "@type": "FAQPage", "mainEntity": qa}
    name = t("Вопросы", "FAQ")
    return document(p,
                    t("Мостик: вопросы и ответы о клиенте Яндекс Телемоста", "Mostik FAQ: questions about the Yandex Telemost client"),
                    t("Ответы на вопросы о Мостике: официальный ли он, сколько стоит, нужен ли он коллегам, как вход через SSO, где данные, как созвоны, уведомления и плагины для ИИ-агентов.",
                      "Answers about Mostik: is it official, what it costs, whether colleagues need it, SSO sign-in, where data lives, calls, notifications and plugins for AI agents."),
                    hero, main, ld=[faq_ld, crumbs_ld(p, name)])


BUILDERS = {"": home, "features/": features, "why/": why, "plugins/": plugins, "download/": download, "faq/": faq}


def not_found():
    return '''<!DOCTYPE html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>Страница не найдена · Мостик</title>
<link rel="icon" type="image/png" sizes="32x32" href="/Mostik/img/favicon-32.png">
<style>''' + styles() + '''</style>
</head>
<body>
<header class="top">
  <nav class="nav wrap">
    <a class="brand" href="/Mostik/"><img src="/Mostik/img/logo-96.png" width="36" height="36" alt="">Мостик</a>
  </nav>
</header>
<main class="band">
  <div class="page-hero wrap">
    <h1>Страница не найдена</h1>
    <p class="lead">Такой страницы нет. Перейдите <a href="/Mostik/">на главную</a>, к <a href="/Mostik/download/">скачиванию</a> или <a href="/Mostik/faq/">вопросам</a>.</p>
    <p class="lead" lang="en">Page not found. Go to the <a href="/Mostik/en/">home page</a>, <a href="/Mostik/en/download/">downloads</a> or the <a href="/Mostik/en/faq/">FAQ</a>.</p>
  </div>
</main>
</body>
</html>
'''


def sitemap():
    urls = []
    for path in PAGES:
        for lang in ("ru", "en"):
            p = Page(lang, path)
            alts = "\n".join(
                f'    <xhtml:link rel="alternate" hreflang="{h}" href="{p.url(lang="en" if h == "en" else "ru")}"/>'
                for h in ("ru", "en", "x-default"))
            urls.append(f"  <url>\n    <loc>{p.url()}</loc>\n{alts}\n  </url>")
    return ('<?xml version="1.0" encoding="UTF-8"?>\n'
            '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9" xmlns:xhtml="http://www.w3.org/1999/xhtml">\n'
            + "\n".join(urls) + "\n</urlset>\n")


def write(rel, text):
    path = os.path.join(ROOT, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def main():
    for path in PAGES:
        for lang in ("ru", "en"):
            out = ("" if lang == "ru" else "en/") + path + "index.html"
            write(out, BUILDERS[path](Page(lang, path)))
    write("404.html", not_found())
    write("sitemap.xml", sitemap())


if __name__ == "__main__":
    main()
