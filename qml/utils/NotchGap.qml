import QtQuick 2.6
import Sailfish.Silica 1.0

// Invisible spacer pushing a page's header below the display cutout (the
// ~3 cm wide notch of the Jolla Phone): app windows reach the physical
// screen top there, and Silica's PageHeader does not account for it, so
// centered content (the chat's context meter) hid under the glass.
//
// SFOS 5 reports the reserved band as Screen.topCutout; on devices
// without cutouts — and on SFOS 4, which has no such property at all
// (hence the typeof guard) — the gap is zero and pages are unchanged.
// In landscape the cutout moves to the side edge and the top band is
// gone, which topCutout already reflects.
Item {
    width: parent !== null ? parent.width : 0
    // A Column lays out children as y += height + spacing. Without a
    // cutout the item has zero height but still contributes its own
    // spacing — invisible in practice (headers already have generous
    // padding). With a cutout it adds the reserved band minus the one
    // spacing it necessarily brings.
    height: cutoutGap > 0
            ? cutoutGap - (parent && parent.spacing !== undefined ? parent.spacing : 0)
            : 0

    readonly property real cutoutGap: {
        if (typeof Screen.hasCutouts === "undefined" || !Screen.hasCutouts) return 0
        var c = Screen.topCutout
        if (!c || c.height <= 0) return 0
        return c.y + c.height + Theme.paddingMedium
    }
}
