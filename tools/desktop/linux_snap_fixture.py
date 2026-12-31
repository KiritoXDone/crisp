"""A native, borderless GTK button that a pixel-only detector cannot locate."""
from pathlib import Path

import gi

if not Path.home().name.startswith("crisp-desktop."):
    raise SystemExit("Run via linux_smoke.sh in an isolated desktop.")

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gtk

window = Gtk.Window(title="Crisp snap fixture")
window.set_decorated(False)
window.set_default_size(780, 550)
window.move(160, 120)
root = Gtk.Fixed()
window.add(root)
card = Gtk.EventBox()
card.set_name("card")
card.set_size_request(460, 300)
root.put(card, 130, 100)
layout = Gtk.Fixed()
card.add(layout)
button = Gtk.Button(label="Run")
button.set_size_request(166, 64)
layout.put(button, 56, 74)
css = Gtk.CssProvider()
css.load_from_data(b"""
window {background: #e0e4ea;}
#card {background: #fcfcfd; border-radius: 12px;}
button, button:hover {background: none; border: 0; box-shadow: none; color: #153154;}
""")
Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), css,
                                         Gtk.STYLE_PROVIDER_PRIORITY_USER)
window.show_all()
Gtk.main()
