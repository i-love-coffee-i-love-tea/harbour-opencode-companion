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
            .replace(/"/g, "&quot;")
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
    h = h.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, function(m, label, url) {
        // The URL came out of already-escaped text (quotes as &quot;), so a
        // raw quote can no longer break the href attribute — but the scheme
        // must still be a web/mail link, never file:/qrc:/data:.
        return safeLinkUrl(url) ? "<a href=\"" + url + "\">" + label + "</a>" : label
    })
    return h
}

/// Whether a markdown link target is safe to emit into the rich-text
/// engine: absolute web/mail links only (no `file:`, `qrc:`, `data:` or
/// other schemes, no quotes/whitespace that could break out of the href
/// attribute).
function safeLinkUrl(u) {
    var s = (u || "") + ""
    if (s.length === 0) return false
    return /^(https?:\/\/|mailto:)/i.test(s)
           && /^[A-Za-z0-9:/.?&;=#%_+@-]+$/.test(s)
}

// ---- GFM pipe tables -------------------------------------------------------
// Chat answers are full of markdown tables; the plain renderer would show
// the raw pipes. Qt 5.6's rich-text engine lays out <table> at its NATURAL
// width (columns never compress), which is exactly what a table on a phone
// needs: the ChatPage renders table segments in a horizontally scrollable
// row (a SilicaFlickable, same idiom as code blocks).

/// Does `ln` look like a table delimiter row (`| --- | :--: | ---: |`)?
function isDelim(ln) {
    return ln.indexOf("|") >= 0 && ln.indexOf("-") >= 0
           && /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(ln)
}

/// Split one table row on unescaped pipes; cells are trimmed. Escaped
/// pipes (`\|`) survive as literal pipes, per GFM.
function tableCells(ln) {
    var ESC = "\u0000"
    var s = ln.trim().replace(/\\\|/g, ESC)
    if (s.charAt(0) === "|") s = s.slice(1)
    if (s.charAt(s.length - 1) === "|") s = s.slice(0, -1)
    var raw = s.split("|")
    var out = []
    for (var i = 0; i < raw.length; i++) {
        out.push(raw[i].replace(/\u0000/g, "|").trim())
    }
    return out
}

/// Is `lines[i]` the header row of a pipe table? GFM demands the header and
/// the delimiter line below it share the cell count; models constantly drop
/// or pad the last cell, so a mismatch is tolerated — tableHtml pads short
/// delimiter rows with "none" alignment and ignores surplus cells. A real
/// `---` rule still can't match: isDelim requires a pipe in the line.
function isTableStart(lines, i) {
    if (i + 1 >= lines.length) return false
    var h = lines[i], d = lines[i + 1]
    if (h.indexOf("|") < 0 || d.indexOf("|") < 0) return false
    return isDelim(d) && tableCells(h).length > 0 && tableCells(d).length > 0
}

/// Per-column alignment from the delimiter row: "left"|"center"|"right"|"none".
function tableAligns(delim) {
    var cells = tableCells(delim)
    var out = []
    for (var i = 0; i < cells.length; i++) {
        var c = cells[i]
        var l = c.charAt(0) === ":"
        var r = c.charAt(c.length - 1) === ":"
        out.push(l && r ? "center" : (r ? "right" : (l ? "left" : "none")))
    }
    return out
}

/// Raw table lines (header, delimiter, body) → rich-text HTML table. The
/// header row renders bold; body rows shorter than the header pad with
/// empty cells, longer rows drop the surplus — GFM behaviour.
function tableHtml(lines) {
    if (!lines || lines.length < 2) return ""
    var header = tableCells(lines[0])
    var aligns = tableAligns(lines[1])
    var out = ['<table border="1" cellspacing="0" cellpadding="4">']
    out.push("<tr>")
    for (var c = 0; c < header.length; c++) {
        out.push("<td><b>" + mdInline(header[c]) + "</b></td>")
    }
    out.push("</tr>")
    for (var r = 2; r < lines.length; r++) {
        var cells = tableCells(lines[r])
        out.push("<tr>")
        for (var c2 = 0; c2 < header.length; c2++) {
            var a = aligns[c2] || "none"
            var tag = a === "none" ? "<td>" : '<td align="' + a + '">'
            out.push(tag + mdInline(cells[c2] !== undefined ? cells[c2] : "") + "</td>")
        }
        out.push("</tr>")
    }
    out.push("</table>")
    return out.join("")
}

/// Render a whole table block — the raw markdown lines carried by the
/// "table" segments of mdSegments — as rich-text HTML.
function mdTableHtml(block) {
    return tableHtml((block || "").split("\n"))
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
        // GFM pipe table → rich-text <table> (the fallback for tables
        // inside prose that goes through this renderer directly, e.g.
        // reasoning; chat text gets table rows instead — mdSegments).
        if (isTableStart(lines, i)) {
            flushPara()
            closeList()
            var tbl = [lines[i], lines[i + 1]]
            i += 2
            while (i < lines.length && lines[i].length > 0 && lines[i].indexOf("|") >= 0) {
                tbl.push(lines[i])
                i++
            }
            i--
            out.push(tableHtml(tbl))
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

/// Split markdown source into alternating prose/code/table segments.
/// Prose segments render as wrapping rich text; code segments become
/// horizontally scrollable monospace rows (one source line each, no
/// re-wrap); GFM pipe tables become "table" segments rendered as
/// horizontally scrollable rich-text tables. Mirrors exactly what
/// mdToHtml understands (``` / ~~~ fences, tables outside fences).
function mdSegments(src) {
    if (!src) return []
    var lines = src.split("\n")
    var segs = []
    var buf = []
    var inCode = false

    function flushSeg(type) {
        var text = buf.join("\n")
        if (text.length > 0) {
            segs.push({ type: type, text: text })
        }
        buf = []
    }

    for (var i = 0; i < lines.length; i++) {
        if (/^\s*(```|~~~)/.test(lines[i])) {
            flushSeg(inCode ? "code" : "text")
            inCode = !inCode
            continue
        }
        if (!inCode && isTableStart(lines, i)) {
            flushSeg("text")
            var tbl = [lines[i], lines[i + 1]]
            i += 2
            while (i < lines.length && lines[i].length > 0 && lines[i].indexOf("|") >= 0) {
                tbl.push(lines[i])
                i++
            }
            i--
            segs.push({ type: "table", text: tbl.join("\n") })
            continue
        }
        buf.push(lines[i])
    }
    flushSeg(inCode ? "code" : "text")
    return segs
}