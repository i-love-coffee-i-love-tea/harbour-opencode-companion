import QtQuick 2.6
import Sailfish.Silica 1.0
import "pages"
import "cover"

ApplicationWindow {
    id: app

    // `bridge` is a context property set by the Rust side
    // (set_object_property("bridge", ...)): the AppBridge QObject with
    // connect_server(), status_json(), etc. It is intentionally NOT
    // redeclared here — a root property of the same name would shadow the
    // context property.

    // Same shape as proven Sailfish apps (harbour-retrofit): `initialPage`
    // must be a `Page`. An earlier revision assigned a `PageStack` here; the
    // window silently rejected the non-Page and rendered a blank white
    // window. Navigation goes through the window's internal `pageStack`
    // context property (push/pop/replace with Qt.resolvedUrl) — available to
    // every page without passing anything around.
    _defaultPageOrientations: Orientation.All

    initialPage: Component { ConnectionPage {} }
    cover: Component { CoverPage {} }
}