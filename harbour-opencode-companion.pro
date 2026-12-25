# i18n driver file only — the app itself is built with cargo through sfdk
# (see rpm/harbour-opencode-companion.spec). This project file exists so the
# standard Qt linguist tools can extract and compile the catalogues:
#
#   lupdate harbour-opencode-companion.pro   # refresh translations/*.ts
#   lrelease translations/*.ts               # .qm files, packaged by the spec
#
# lupdate scans every QML file under SOURCES; new pages need no registration.
TEMPLATE = app
TARGET = harbour-opencode-companion
QT =
CODEC = UTF-8
# lupdate 5.6 expands neither globs nor $$files() reliably in SOURCES, so
# let qmake's $$system() enumerate the tree (relative to this .pro file).
SOURCES = $$system(find qml -type f)
TRANSLATIONS = translations/harbour-opencode-companion_de_DE.ts \
               translations/harbour-opencode-companion_en.ts
