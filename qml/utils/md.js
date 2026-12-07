.pragma library

// ---- markdown -> rich text -------------------------------------------------
// QtQuick 5.6 has no markdown support, and chat text is full of it —
// raw markup used to show up verbatim. Convert the common subset
// (fenced code, headings, lists, rules, inline code/bold/italic,
// links) into the small HTML subset the rich-text engine understands.
// Everything is escaped BEFORE tags are added, so stray markup in model
// output can never inject tags.
//
// Pure string functions only: no QML context, no Theme (not guaranteed
// to resolve inside a .pragma library on Qt 5.6). diffHtml therefore
// takes its dim context-line color as a parameter; the caller passes
// Theme.secondaryColor.

var DIFF_REMOVED = "#e05c5c"
var DIFF_ADDED = "#5ca05c"

function mdEsc(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
}

/// Edit-diff lines (server-computed: op " "/"-"/"+") as colored rich
/// text — removed lines red, added green, context dim. Text is escaped
/// before any tag is added, same rule as the markdown renderer.
/// Rich text collapses whitespace runs and eats indentation, so every
/// space becomes &nbsp; (and a tab, 4 of them) — the diff only makes
/// sense with the code's alignment intact.
function hasDiff(part) {
    return !!part && part.diff !== undefined && part.diff !== null
           && part.diff.length > 0
}

function diffHtml(lines, dimColor) {
    if (!lines || lines.length === 0) return ""
    var out = []
    for (var i = 0; i < lines.length; i++) {
        var l = lines[i]
        var color = l.op === "-" ? DIFF_REMOVED
                  : (l.op === "+" ? DIFF_ADDED : dimColor)
        var text = mdEsc((l.op === " " ? "  " : l.op) + " " + (l.text || ""))
        text = text.replace(/\t/g, "&nbsp;&nbsp;&nbsp;&nbsp;")
                   .replace(/ /g, "&nbsp;")
        out.push('<font color="' + color + '">' + text + "</font>")
    }
    return out.join("<br/>")
}

function mdInline(s) {
    var h = mdEsc(s)
    // Inline code keeps its spaces (&nbsp;) — code is wrong when
    // reformatted by the HTML whitespace rules. Explicit family:
    // <tt>'s generic monospace does not resolve on-device.
    h = h.replace(/`([^`]+)`/g, function(m, p1) {
        return '<font face="DejaVu Sans Mono">'
               + p1.replace(/ /g, "&nbsp;") + "</font>"
    })
    h = h.replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>")
    h = h.replace(/__([^_]+)__/g, "<b>$1</b>")
    h = h.replace(/\*([^*\n]+)\*/g, "<i>$1</i>")
    h = h.replace(/(^|\s)_([^_\n]+)_(?=\s|$)/g, "$1<i>$2</i>")
    h = h.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, "<a href=\"$2\">$1</a>")
    return h
}

function mdToHtml(src) {
    if (!src) return ""
    var lines = src.split("\n")
    var out = []
    var inCode = false
    var code = []
    var listTag = ""
    var para = []

    function flushPara() {
        if (para.length > 0) {
            var parts = []
            for (var i = 0; i < para.length; i++) parts.push(mdInline(para[i]))
            out.push(parts.join("<br>"))
            para = []
        }
    }
    function closeList() {
        if (listTag !== "") {
            out.push("</" + listTag + ">")
            listTag = ""
        }
    }
    function flushCode() {
        if (code.length > 0) {
            // Rich text collapses whitespace runs and eats indentation,
            // so code lines keep every space as &nbsp; (tab → 4), one
            // <br> per line inside an explicit monospace family.
            var html = []
            for (var i = 0; i < code.length; i++) {
                html.push(mdEsc(code[i])
                          .replace(/\t/g, "&nbsp;&nbsp;&nbsp;&nbsp;")
                          .replace(/ /g, "&nbsp;"))
            }
            out.push('<font face="DejaVu Sans Mono">' + html.join("<br>") + "</font>")
            code = []
        }
    }

    for (var i = 0; i < lines.length; i++) {
        var ln = lines[i]
        // Fenced code block: content is escaped but never markup-processed.
        if (/^\s*```/.test(ln)) {
            if (inCode) {
                flushCode()
                inCode = false
            } else {
                flushPara()
                closeList()
                inCode = true
            }
            continue
        }
        if (inCode) {
            code.push(ln)
            continue
        }
        var hm = ln.match(/^(#{1,6})\s+(.*)$/)
        if (hm) {
            flushPara()
            closeList()
            var lvl = hm[1].length
            out.push("<h" + lvl + ">" + mdInline(hm[2]) + "</h" + lvl + ">")
            continue
        }
        if (/^\s*(-{3,}|\*{3,}|_{3,})\s*$/.test(ln)) {
            flushPara()
            closeList()
            out.push("<hr>")
            continue
        }
        var ul = ln.match(/^\s*[-*]\s+(.*)$/)
        var ol = ln.match(/^\s*\d+[.)]\s+(.*)$/)
        if (ul || ol) {
            flushPara()
            var want = ul ? "ul" : "ol"
            if (listTag !== want) {
                closeList()
                out.push("<" + want + ">")
                listTag = want
            }
            out.push("<li>" + mdInline((ul || ol)[1]) + "</li>")
            continue
        }
        if (ln.length === 0) {
            flushPara()
            closeList()
            continue
        }
        para.push(ln)
    }
    if (inCode) flushCode()
    flushPara()
    closeList()
    return out.join("")
}

/// Split markdown source into alternating prose/code segments at fenced
/// blocks. Prose segments render as wrapping rich text; code segments
/// become horizontally scrollable monospace rows (one source line each,
/// no re-wrap). Mirrors exactly what mdToHtml understands (``` fences).
function mdSegments(src) {
    if (!src) return []
    var lines = src.split("\n")
    var segs = []
    var buf = []
    var inCode = false
    for (var i = 0; i < lines.length; i++) {
        if (/^\s*(```|~~~)/.test(lines[i])) {
            var text = buf.join("\n")
            if (text.length > 0) {
                segs.push({ type: inCode ? "code" : "text", text: text })
            }
            buf = []
            inCode = !inCode
            continue
        }
        buf.push(lines[i])
    }
    var tail = buf.join("\n")
    if (tail.length > 0) {
        segs.push({ type: inCode ? "code" : "text", text: tail })
    }
    return segs
}