// ECharts helpers for the stats page.
// Called from WASM via wasm_bindgen extern functions.
(function() {
    // ECharts reports a missing point differently depending on series and axis
    // type: null, undefined, or a non-finite number, and each of those
    // stringifies straight into a tooltip as "null", "undefined" or "NaN".
    // Charts emit gaps deliberately: moving-average and velocity warm-up
    // windows, and blocks with nothing to measure (an empty block has no
    // inputs to classify). A gap is a normal state to render, not an error,
    // so every tooltip formatter routes missing values through these.
    var NO_VALUE = '—';
    function hasNoValue(v) {
        return v === null || v === undefined ||
            (typeof v === 'number' && !isFinite(v));
    }

    window.scrollChartIntoView = function(elementId) {
        var el = document.getElementById(elementId);
        if (!el) return;
        // Find the parent card (rounded-2xl container)
        var card = el.closest('[class*="rounded-2xl"]') || el;
        // Small delay to let expand transition start
        setTimeout(function() {
            var rect = card.getBoundingClientRect();
            var offset = window.scrollY + rect.top - 70;
            window.scrollTo({ top: offset, behavior: 'smooth' });
        }, 50);
    };

    window.initChart = function(elementId) {
        var el = document.getElementById(elementId);
        if (!el || el._chart) return;
        if (typeof echarts === 'undefined') return;
        el._chart = echarts.init(el, null, { renderer: 'canvas' });
        el._resizeObs = new ResizeObserver(function() { if (el._chart) el._chart.resize(); });
        el._resizeObs.observe(el);
    };

    // Lazy chart rendering: only render charts visible (or within 200px of
    // viewport). When a chart scrolls far away (600px), dispose it to free
    // canvas memory. Re-inits automatically on scroll back via stored JSON.
    var _enterObserver = typeof IntersectionObserver !== 'undefined' ? new IntersectionObserver(function(entries) {
        entries.forEach(function(entry) {
            if (entry.isIntersecting) {
                var el = entry.target;
                el._lazyVisible = true;
                // Render from stored or pending JSON
                var json = el._pendingJson || el._storedOptionJson;
                if (json) {
                    window.setChartOption(el.id, json);
                    el._pendingJson = null;
                }
            }
        });
    }, { rootMargin: '200px' }) : null;

    // Separate observer for exit detection with larger margin.
    // Defer disposal to avoid destroying a chart mid-render cycle.
    var _exitObserver = typeof IntersectionObserver !== 'undefined' ? new IntersectionObserver(function(entries) {
        entries.forEach(function(entry) {
            if (!entry.isIntersecting) {
                var el = entry.target;
                el._lazyVisible = false;
                if (el._chart) {
                    setTimeout(function() {
                        // Re-check: user may have scrolled back before timeout
                        if (el._lazyVisible || !el._chart) return;
                        if (el._resizeObs) { el._resizeObs.disconnect(); el._resizeObs = null; }
                        el._chart.dispose();
                        el._chart = null;
                        el._lastOptionJson = null;
                        el._clickRegistered = false;
                    }, 100);
                }
            }
        });
    }, { rootMargin: '600px' }) : null;


    window.setChartOptionLazy = function(elementId, optionJson, _attempt) {
        var el = document.getElementById(elementId);
        if (!el) {
            // Element doesn't exist yet: retry up to 3 animation frames so a
            // unmounted/removed chart ID never spins an infinite rAF loop (F4).
            var attempt = _attempt || 0;
            if (attempt >= 3) return;
            requestAnimationFrame(function() {
                window.setChartOptionLazy(elementId, optionJson, attempt + 1);
            });
            return;
        }
        // Always store latest JSON for re-init on scroll back
        el._storedOptionJson = optionJson;
        if (el._lazyVisible) {
            // Already visible: render immediately
            window.setChartOption(elementId, optionJson);
        } else {
            // Store pending JSON and start observing
            el._pendingJson = optionJson;
            if (_enterObserver) {
                if (!el._lazyObserved) {
                    el._lazyObserved = true;
                    _enterObserver.observe(el);
                    if (_exitObserver) _exitObserver.observe(el);
                }
            } else {
                // Fallback: no IntersectionObserver support: render immediately
                window.setChartOption(elementId, optionJson);
            }
        }
    };

    // Apply mobile-specific option tweaks (called on init and resize)
    // Must match SI_AXIS_SENTINEL in src/stats/charts/mod.rs. The chart option
    // is serialised from Rust, where a JS function cannot be expressed, so an
    // axis that wants abbreviated labels marks itself with this string and we
    // swap in the real formatter here.
    var SI_AXIS_SENTINEL = '__si_suffix__';

    // Must match TOOLTIP_FIXED3_SENTINEL in src/stats/charts/mod.rs. ECharts
    // trims trailing zeros, so a tooltip listing 0.74, 0, 0 and -0.001 showed
    // four precisions in one column and made eight lines that do cancel look
    // like they did not. Three places is the builders' full stored precision.
    var TOOLTIP_FIXED3_SENTINEL = '__fixed3__';

    // 1 -> "1", 1500 -> "1.5K", 1.6e14 -> "160T".
    //
    // Exists for quantities with no natural scaled unit that span many orders
    // of magnitude. Difficulty runs from 1 at genesis to 1.6e14 today, so no
    // fixed divisor works: dividing by 1e12 put every historical value below
    // 1, where the axis rendered its floor as "0.0000000001".
    //
    // Carried past T for hash rate, which runs near 1e21 and rendered as
    // "1.1e+21" on an axis whose rail said "1090001177.5T": two unreadable
    // spellings of the same number that did not even agree. E is the suffix
    // this metric is quoted in everywhere, so it is not one a reader has to
    // look up. Beyond Z, exponential notation is still the fallback.
    function siSuffix(v) {
        if (v === 0) return '0';
        if (!isFinite(v)) return String(v);
        var neg = v < 0;
        var n = Math.abs(v);
        var units = [
            { at: 1e21, s: 'Z' },
            { at: 1e18, s: 'E' },
            { at: 1e15, s: 'P' },
            { at: 1e12, s: 'T' },
            { at: 1e9,  s: 'G' },
            { at: 1e6,  s: 'M' },
            { at: 1e3,  s: 'K' }
        ];
        var out;
        if (n >= 1e24) {
            out = n.toExponential(1);
        } else {
            var u = null;
            for (var i = 0; i < units.length; i++) {
                if (n >= units[i].at) { u = units[i]; break; }
            }
            if (u) {
                // One decimal, dropped when it is zero: 160T, but 126.4T.
                //
                // Rounding to a whole number above 10 collided adjacent
                // ticks. Difficulty over 1M runs 126.2T to 127.1T, so two
                // gridlines at different heights both printed "126T" and the
                // axis read as a rendering fault. ECharts passes the
                // formatter a value and not the tick interval, so there is no
                // way to choose the precision from the spacing; one decimal
                // is the least that separates ticks at this scale, and
                // Number() takes it back off when it is ".0".
                out = Number((n / u.at).toFixed(1)) + u.s;
            } else if (n >= 1) {
                out = String(Number(n.toPrecision(3)));
            } else {
                // Three significant figures below 1, not one or two.
                //
                // A log axis floor is set by `round_sig(lo, 3, Down)` so that
                // the printed bound contains the data. Rounding it again here
                // undoes that: a floor of 0.000285 shown as "3e-4" claims the
                // axis starts above the point sitting on it. Number() gives
                // the decimal form down to 1e-6 and switches to an exponent
                // below that, which is where the leading zeros stop being
                // readable anyway.
                out = String(Number(n.toPrecision(3)));
            }
        }
        return neg ? '-' + out : out;
    }

    // Must match the constants in src/stats/charts/mod.rs.
    var DATE_MONTH_YEAR = '__date_month_year__';
    var DATE_DAY_MONTH = '__date_day_month__';
    var MONTHS = ['Jan','Feb','Mar','Apr','May','Jun',
                  'Jul','Aug','Sep','Oct','Nov','Dec'];

    // The category axis carries 'YYYY-MM-DD' and keeps it: the key figures
    // read it back to date the peak and low, and the CSV export takes its
    // first column from it. Only the label is shortened, and Rust picks which
    // shortening from the span it can see.
    //
    // Parsed by hand rather than with `new Date(s)`, which would apply the
    // viewer's timezone and can shift a date by a day either way.
    function shortDate(value, style) {
        var m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(value));
        if (!m) return value;
        var year = m[1], mon = MONTHS[parseInt(m[2], 10) - 1], day = m[3];
        if (!mon) return value;
        if (style === DATE_MONTH_YEAR) {
            return mon + " '" + year.slice(2);
        }
        return String(parseInt(day, 10)) + ' ' + mon;
    }

    // Must match the constants in src/stats/charts/mod.rs.
    var CALENDAR_TICK_SENTINEL = '__calendar_ticks__';
    var CALENDAR_TICK_DATA_KEY = '__calendarTicks';

    // Replace the sentinel on every axis that asked for it. Runs on each
    // setOption, since the option is rebuilt whenever the range, the overlays
    // or the scale change.
    //
    // Idempotent: a second pass over the same object sees functions rather
    // than sentinel strings and leaves them alone, which matters because the
    // resize path re-decorates an option it has already decorated.
    function applyAxisSentinels(opts) {
        ['yAxis', 'xAxis'].forEach(function(key) {
            var axes = opts[key];
            if (!axes) return;
            if (!Array.isArray(axes)) axes = [axes];
            axes.forEach(function(axis) {
                if (!axis || !axis.axisLabel) return;
                var f = axis.axisLabel.formatter;
                if (f === SI_AXIS_SENTINEL) {
                    axis.axisLabel.formatter = function(v) {
                        return siSuffix(v);
                    };
                } else if (f === DATE_MONTH_YEAR || f === DATE_DAY_MONTH) {
                    axis.axisLabel.formatter = function(v) {
                        return shortDate(v, f);
                    };
                }
                applyCalendarTicks(axis.axisLabel);
            });
        });
    }

    // Idempotent for the same reason applyAxisSentinels is: the resize path
    // re-decorates an option it has already decorated, and by then the
    // sentinel is a function.
    function applyTooltipSentinel(opts) {
        var tips = opts.tooltip;
        if (!tips) return;
        if (!Array.isArray(tips)) tips = [tips];
        tips.forEach(function(t) {
            if (t && t.valueFormatter === TOOLTIP_FIXED3_SENTINEL) {
                t.valueFormatter = function(v) {
                    return (v === null || v === undefined || isNaN(v))
                        ? '' : Number(v).toFixed(3);
                };
            }
        });
    }

    // Turn the index list Rust computed into the predicate ECharts wants.
    //
    // `axisLabel.interval` only accepts a function for per-index control, and
    // a function cannot be serialised from Rust, so the indices ride across
    // as data and become a closure here. See `calendar_tick_indices` for why
    // index arithmetic cannot be left to pick calendar labels.
    function applyCalendarTicks(label) {
        if (label.interval !== CALENDAR_TICK_SENTINEL) return;
        var idx = label[CALENDAR_TICK_DATA_KEY];
        delete label[CALENDAR_TICK_DATA_KEY];
        if (!Array.isArray(idx) || !idx.length) {
            // Nothing to install. Hand the axis back to ECharts rather than
            // leaving the sentinel in place, where it would be read as a
            // string and label nothing at all.
            label.interval = 'auto';
            return;
        }
        var keep = Object.create(null);
        for (var i = 0; i < idx.length; i++) keep[idx[i]] = true;
        label.interval = function(index) {
            return keep[index] === true;
        };
    }

    // Break a label over two lines at whichever space leaves the two halves
    // closest in length, so "Avg Size (MB)" becomes "Avg Size" over "(MB)"
    // rather than "Avg" over "Size (MB)". A label with no space is returned
    // untouched: a mid-word break reads worse than a long line.
    function wrapIntoTwoLines(label) {
        var words = String(label).split(' ');
        if (words.length < 2) return label;
        var best = label;
        var bestWidest = Infinity;
        for (var i = 1; i < words.length; i++) {
            var head = words.slice(0, i).join(' ');
            var tail = words.slice(i).join(' ');
            var widest = Math.max(head.length, tail.length);
            if (widest < bestWidest) {
                bestWidest = widest;
                best = head + '\n' + tail;
            }
        }
        return best;
    }

    function applyMobileAdjustments(opts) {
        if (window.innerWidth >= 640) return;
        // Hide toolbox: not usable on touch screens
        if (opts.toolbox) opts.toolbox.show = false;
        // Scroll legend on mobile: right-aligned to avoid Y-axis overlap
        if (opts.legend) {
            opts.legend.type = 'scroll';
            opts.legend.left = undefined;
            opts.legend.right = 0;
            opts.legend.width = '65%';
            opts.legend.textStyle = opts.legend.textStyle || {};
            opts.legend.textStyle.fontSize = 11;
            opts.legend.itemWidth = 14;
            opts.legend.itemHeight = 8;
            opts.legend.itemGap = 6;
            opts.legend.pageIconSize = 10;
            opts.legend.pageIconColor = 'rgba(255,255,255,0.7)';
            opts.legend.pageIconInactiveColor = 'rgba(255,255,255,0.2)';
            opts.legend.pageTextStyle = { color: 'rgba(255,255,255,0.4)', fontSize: 10 };

            // A named Y axis renders its name at the top left, which is the
            // same row the legend sits on. With five short series, as on Fee
            // Rate Bands, the legend reaches left far enough to overlap it and
            // the axis numbers. Give the legend its own row below the name and
            // move the plot down to match.
            var named = (opts.yAxis ? (Array.isArray(opts.yAxis) ? opts.yAxis : [opts.yAxis]) : [])
                .some(function (a) { return a && a.name; });
            var manySeries = Array.isArray(opts.series) && opts.series.length >= 4;
            if (named && manySeries) {
                var drop = 18;
                opts.legend.top = (typeof opts.legend.top === 'number' ? opts.legend.top : 0) + drop;
                opts.legend.right = 4;
                opts.legend.width = '92%';
                (Array.isArray(opts.grid) ? opts.grid : (opts.grid ? [opts.grid] : []))
                    .forEach(function (g) {
                        g.top = (typeof g.top === 'number' ? g.top : 50) + drop;
                    });
            }
        }
        // Shorten Y-axis labels with K/M/B suffixes to save horizontal space
        var yAxes = opts.yAxis ? (Array.isArray(opts.yAxis) ? opts.yAxis : [opts.yAxis]) : [];
        var hasRightAxis = yAxes.length > 1;
        var hasCategoryY = false;
        yAxes.forEach(function(ya) {
            if (!ya) return;
            if (ya.type === 'category') {
                hasCategoryY = true;
                // Horizontal bar charts: compact category labels
                ya.axisLabel = ya.axisLabel || {};
                ya.axisLabel.fontSize = 10;
                ya.axisLabel.width = 50;
                ya.axisLabel.overflow = 'truncate';
                return;
            }
            // Hide axis name on mobile: chart title/description provides context
            ya.name = '';
            // Remove right-axis offset on mobile (overlays add 60px offset)
            if (ya.offset) ya.offset = 0;
            // Compact number formatting
            ya.axisLabel = ya.axisLabel || {};
            ya.axisLabel.fontSize = 11;
            if (!ya.axisLabel.formatter || typeof ya.axisLabel.formatter !== 'function') {
                ya.axisLabel.formatter = function(v) {
                    if (v === 0) return '0';
                    var abs = Math.abs(v);
                    if (abs >= 1e9) return (v / 1e9).toFixed(1) + 'B';
                    if (abs >= 1e6) return (v / 1e6).toFixed(1) + 'M';
                    if (abs >= 1e4) return (v / 1e3).toFixed(0) + 'K';
                    if (abs >= 1e3) return (v / 1e3).toFixed(1) + 'K';
                    if (abs < 1 && abs > 0) return v.toFixed(2);
                    return v.toLocaleString();
                };
            }
        });
        // Compact grid
        if (opts.grid) {
            opts.grid.left = hasCategoryY ? 60 : 35;
            opts.grid.right = hasRightAxis ? 35 : 10;
            // Reduce bottom padding for rotated labels
            if (opts.grid.bottom && opts.grid.bottom > 50) {
                opts.grid.bottom = 50;
            }
        }
        // Smaller X-axis labels on mobile
        var xAxes = opts.xAxis ? (Array.isArray(opts.xAxis) ? opts.xAxis : [opts.xAxis]) : [];
        xAxes.forEach(function(xa) {
            if (!xa) return;
            xa.axisLabel = xa.axisLabel || {};
            xa.axisLabel.fontSize = 11;
            // A category axis carrying only a few labels still loses some of
            // them on a phone: ECharts hides whichever would overlap
            // its neighbour, so Halving Era drew two of its four metric names
            // and gave no sign the other two existed. Dropping a date out of
            // a long run costs nothing, but dropping half the categories of a
            // four-category chart removes the thing being compared. With this
            // few there is room for all of them once each may wrap, so show
            // every label and break it over two lines.
            if (xa.type === 'category' && Array.isArray(xa.data)
                && xa.data.length > 1 && xa.data.length <= 6) {
                xa.axisLabel.interval = 0;
                xa.axisLabel.fontSize = 10;
                xa.axisLabel.lineHeight = 12;
                if (!xa.axisLabel.formatter) {
                    xa.axisLabel.formatter = wrapIntoTwoLines;
                }
            }
        });
        // DataZoom slider: reduce height on mobile
        if (opts.dataZoom && Array.isArray(opts.dataZoom)) {
            opts.dataZoom.forEach(function(dz) {
                if (dz.type === 'slider') {
                    // Shorter than desktop but still a finger-width grab
                    // target; 15 was thinner than a scrollbar.
                    dz.height = 22;
                    dz.bottom = 5;
                }
            });
            // Tighten grid bottom to match smaller slider
            if (opts.grid && opts.grid.bottom >= 60) {
                opts.grid.bottom = 45;
            }
        }
        // Series-specific adjustments
        if (opts.series && Array.isArray(opts.series)) {
            opts.series.forEach(function(s) {
                // Pie charts: smaller radius and shorter label lines
                if (s.type === 'pie') {
                    s.radius = ['35%', '65%'];
                    if (s.label) {
                        s.label.fontSize = 10;
                    }
                    if (s.labelLine) {
                        s.labelLine.length = 6;
                        s.labelLine.length2 = 4;
                    }
                }
                // Gauge charts: leave as-is (dashboard mempool gauge needs full size)
                // Scatter charts: slightly larger symbols for touch targets
                if (s.type === 'scatter' && s.symbolSize && typeof s.symbolSize === 'number' && s.symbolSize < 6) {
                    s.symbolSize = 6;
                }
            });
        }
    }

    // Time-sliced rAF queue for ECharts updates. A range change can hand
    // us ~29 fresh options in one tick; rendering them synchronously
    // blocks paint for seconds on mobile and hides the new selector value
    // and skeletons. Map keying coalesces repeat updates for the same
    // element to the latest payload (latest wins).
    var _pendingChartUpdates = new Map();
    var _pendingRafId = null;
    // ECharts.setOption is 50-150ms per chart on mobile so one render
    // blows the budget; that's fine, we still yield between charts.
    var _RENDER_BUDGET_MS = 12;

    function _processPendingCharts() {
        _pendingRafId = null;
        var deadline = (typeof performance !== 'undefined' ? performance.now() : Date.now()) + _RENDER_BUDGET_MS;
        var keys = Array.from(_pendingChartUpdates.keys());
        for (var i = 0; i < keys.length; i++) {
            var el = keys[i];
            var json = _pendingChartUpdates.get(el);
            _pendingChartUpdates.delete(el);
            _renderChartOptionImmediate(el, json);
            var now = (typeof performance !== 'undefined' ? performance.now() : Date.now());
            if (now >= deadline && _pendingChartUpdates.size > 0) break;
        }
        if (_pendingChartUpdates.size > 0 && _pendingRafId === null) {
            _pendingRafId = requestAnimationFrame(_processPendingCharts);
        }
    }

    function _scheduleChartUpdate(el, optionJson) {
        _pendingChartUpdates.set(el, optionJson);
        if (_pendingRafId === null) {
            _pendingRafId = requestAnimationFrame(_processPendingCharts);
        }
    }

    window.setChartOption = function(elementId, optionJson, isRetry) {
        var el = document.getElementById(elementId);
        if (!el) {
            // Element doesn't exist yet: one-frame retry for reactive closure timing
            if (!isRetry) {
                requestAnimationFrame(function() { window.setChartOption(elementId, optionJson, true); });
            }
            return;
        }
        if (typeof echarts === 'undefined') {
            // ECharts not loaded yet: retry with limit to avoid infinite loop
            if (!el._echartsRetry) el._echartsRetry = 0;
            if (el._echartsRetry >= 25) { // ~5 seconds max
                console.warn('ECharts failed to load for', elementId);
                el.textContent = '';
                var msg = document.createElement('div');
                msg.style.cssText = 'display:flex;align-items:center;justify-content:center;height:100%;color:rgba(255,255,255,0.3);font-size:13px';
                msg.textContent = 'Charts failed to load. Please refresh the page.';
                el.appendChild(msg);
                return;
            }
            el._echartsRetry++;
            setTimeout(function() { window.setChartOption(elementId, optionJson); }, 200);
            return;
        }
        // Defer the heavy ECharts work into the rAF queue so a multi-chart
        // reactive cascade doesn't block the next paint.
        el._echartsRetry = 0;
        _scheduleChartUpdate(el, optionJson);
    };

    function _renderChartOptionImmediate(el, optionJson) {
        // Element may have been removed (route change, fullscreen close)
        // between scheduling and processing. Bail silently.
        if (!el || !el.isConnected) return;
        if (typeof echarts === 'undefined') return;
        // Defer init while inside a display:none tab container so ECharts
        // never lays out against 0x0 dimensions.
        if (el.offsetWidth === 0 && el.offsetHeight === 0) {
            el._pendingJson = optionJson;
            el._lazyVisible = false;
            return;
        }
        if (!el._chart) {
            el.textContent = ''; // clear error message if one was shown
            el._chart = echarts.init(el, null, { renderer: 'canvas' });
            el._lastOptionJson = null; // reset dedup on fresh init
            if (el._resizeObs) el._resizeObs.disconnect();
            el._resizeObs = new ResizeObserver(function() { if (el._chart) el._chart.resize(); });
            el._resizeObs.observe(el);
        }
        // Skip if option JSON unchanged (prevents zoom/pan reset)
        if (el._lastOptionJson === optionJson) return;
        el._lastOptionJson = optionJson;
        el._storedOptionJson = optionJson; // keep a copy for resize re-apply
        var elementId = el.id;

        try {
            var opts = JSON.parse(optionJson);
            opts.animation = false;
            // Cache series array for tooltip (avoids getOption() deep-copy per hover)
            el._cachedSeries = opts.series || [];
            // Halving era chart: show actual values in tooltip
            if (opts.tooltip && opts.tooltip._useRawValues) {
                delete opts.tooltip._useRawValues;
                opts.tooltip.formatter = function(params) {
                    if (!params || !params.length) return '';
                    var header = '<div style="color:rgba(255,255,255,0.5);font-size:12px;margin-bottom:4px">' + (params[0].axisValueLabel || params[0].name || '') + '</div>';
                    var lines = '';
                    for (var i = 0; i < params.length; i++) {
                        var p = params[i];
                        var raw = p.data && p.data._raw !== undefined ? p.data._raw : p.value;
                        var unit = p.data && p.data._unit ? ' ' + p.data._unit : '';
                        var missing = hasNoValue(raw);
                        var formatted = missing ? NO_VALUE : (typeof raw === 'number' ? (raw < 1 && raw > 0 ? raw.toFixed(4) : raw.toLocaleString(undefined, {maximumFractionDigits: 2})) : raw);
                        if (missing) unit = '';
                        lines += '<div style="display:flex;justify-content:space-between;gap:12px;line-height:1.6">';
                        lines += (p.marker || '') + '<span style="flex:1;color:rgba(255,255,255,0.7)">' + (p.seriesName || '') + '</span>';
                        lines += '<span style="font-weight:600;color:rgba(255,255,255,0.9)">' + formatted + unit + '</span>';
                        lines += '</div>';
                    }
                    return header + lines;
                };
            }
            // Custom tooltip: show block height in per-block mode, format values
            if (opts.tooltip && opts.tooltip.trigger === 'axis' && !opts.tooltip.formatter) {
                // Per series, not per chart. A comparison series sits on the
                // right axis with its own unit, and reading the unit off
                // yAxis[0] labelled a transaction count as "3354.00%" because
                // the chart it was laid over happened to be a percentage.
                var axisNames = [];
                if (opts.yAxis) {
                    var axes = Array.isArray(opts.yAxis) ? opts.yAxis : [opts.yAxis];
                    for (var ai = 0; ai < axes.length; ai++) {
                        axisNames.push((axes[ai] && axes[ai].name) || '');
                    }
                    // On a horizontal bar chart the categories are on y and
                    // the quantity is on x, so the unit is named there. Read
                    // it off x when y is holding the category names, or every
                    // value prints bare.
                    if (axes.length === 1 && axes[0] && axes[0].type === 'category' && opts.xAxis) {
                        var xa = Array.isArray(opts.xAxis) ? opts.xAxis[0] : opts.xAxis;
                        axisNames[0] = (xa && xa.name) || axisNames[0];
                    }
                }
                var seriesAxis = [];
                if (Array.isArray(opts.series)) {
                    for (var sj = 0; sj < opts.series.length; sj++) {
                        seriesAxis.push((opts.series[sj] || {}).yAxisIndex || 0);
                    }
                }
                function isPctSeries(seriesIndex) {
                    var name = axisNames[seriesAxis[seriesIndex] || 0] || '';
                    return name.indexOf('%') !== -1;
                }
                var chartEl = el;
                opts.tooltip.formatter = function(params) {
                    try {
                    if (!params || !params.length) return '';
                    var first = params[0];
                    if (!first) return '';
                    var header;
                    // Any category axis, not only one on x. A horizontal bar
                    // chart reports 'yAxis.category', fell through to the
                    // date branch, and printed every header as 1/1/1970.
                    if (first.axisType && first.axisType.indexOf('category') !== -1) {
                        header = first.axisValueLabel || first.name || '';
                    } else {
                        var ts = first.data && Array.isArray(first.data) ? first.data[0] : first.value;
                        header = new Date(ts).toLocaleString();
                    }
                    var height = first.data && Array.isArray(first.data) && first.data.length >= 3 && typeof first.data[2] === 'number' ? first.data[2] : null;
                    if (height !== null) {
                        header += '&nbsp;&nbsp;<span style="color:#f7931a;font-size:11px">Block #' + height.toLocaleString() + '</span>';
                    }
                    var lines = '<div style="font-size:12px;color:rgba(255,255,255,0.5);margin-bottom:4px">' + header + '</div>';

                    // Build a lookup of series in params (ECharts may omit zero-value series)
                    var paramMap = {};
                    for (var i = 0; i < params.length; i++) {
                        if (params[i]) paramMap[params[i].seriesIndex] = params[i];
                    }

                    // Use cached series only when params is missing some series
                    // (stacked charts with zero values). Otherwise use params directly.
                    var cached = chartEl._cachedSeries || [];
                    var useCached = cached.length > 0 && params.length < cached.length;
                    var seriesCount = useCached ? cached.length : params.length;
                    var dataIndex = first.dataIndex;

                    for (var si = 0; si < seriesCount; si++) {
                        var p = paramMap[si];
                        var val, name, marker;
                        if (p) {
                            val = p.data && Array.isArray(p.data) ? p.data[1] : p.value;
                            name = p.seriesName || '';
                            marker = p.marker || '';
                        } else if (useCached) {
                            // Series not in params (zero value): read from cache
                            var s = cached[si];
                            if (!s || !s.data || !Array.isArray(s.data) || dataIndex >= s.data.length || !s.data[dataIndex]) continue;
                            var d = s.data[dataIndex];
                            val = Array.isArray(d) ? d[1] : d;
                            name = s.name || '';
                            var color = (s.itemStyle && s.itemStyle.color) || '#ccc';
                            marker = '<span style="display:inline-block;margin-right:4px;border-radius:10px;width:10px;height:10px;background-color:' + color + '"></span>';
                        } else {
                            continue;
                        }

                        var formatted;
                        if (hasNoValue(val)) {
                            formatted = NO_VALUE;
                        } else if (typeof val !== 'number') {
                            formatted = val;
                        } else if (isPctSeries(si)) {
                            formatted = parseFloat(val.toPrecision(10)).toFixed(2) + '%';
                        } else if (Number.isInteger(val)) {
                            formatted = val.toLocaleString();
                        } else if (Math.abs(val) < 0.01) {
                            // Two decimals turns every small value into
                            // "0.00". Max transaction fee is in BTC, so a
                            // real 0.000077 BTC fee read as zero in the
                            // tooltip while the bar was plainly there. Three
                            // significant figures keeps the magnitude
                            // whatever the unit, which matters because the
                            // same formatter serves BTC, sat/vB and counts.
                            formatted = parseFloat(val.toPrecision(3)).toString();
                        } else {
                            formatted = parseFloat(val.toPrecision(10)).toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
                        }
                        lines += '<div style="display:flex;align-items:center;gap:6px;font-size:12px">';
                        lines += marker;
                        lines += '<span style="flex:1;color:rgba(255,255,255,0.7)">' + name + '</span>';
                        lines += '<span style="font-weight:600;color:rgba(255,255,255,0.9)">' + formatted + '</span>';
                        lines += '</div>';
                    }
                    return lines;
                    } catch(e) { return ''; }
                };
            }
            // Item tooltips (scatter/pie): show block height + value
            if (opts.tooltip && opts.tooltip.trigger === 'item' && !opts.tooltip.formatter) {
                var noTime = opts.tooltip._noTimeFormat;
                delete opts.tooltip._noTimeFormat;
                opts.tooltip.formatter = function(p) {
                    if (!p.data || !Array.isArray(p.data)) return p.name || '';
                    var d = p.data;
                    var height = d.length >= 3 && typeof d[2] === 'number' ? 'Block #' + d[2].toLocaleString() : '';
                    if (noTime) {
                        // Non-time scatter: show x and y values directly
                        var xVal = hasNoValue(d[0]) ? NO_VALUE : (typeof d[0] === 'number' ? d[0].toFixed(1) : d[0]);
                        var yVal = hasNoValue(d[1]) ? NO_VALUE : (typeof d[1] === 'number' ? d[1].toFixed(1) : d[1]);
                        var lines = '';
                        if (height) lines += '<span style="color:#f7931a;font-size:11px">' + height + '</span><br>';
                        lines += (p.marker || '') + ' ' + xVal + '% / ' + yVal + ' sat/vB';
                        return lines;
                    }
                    var time = new Date(d[0]).toLocaleString();
                    var val = hasNoValue(d[1]) ? NO_VALUE : (typeof d[1] === 'number' ? d[1].toFixed(2) : d[1]);
                    var header = '<div style="color:rgba(255,255,255,0.5);font-size:12px;margin-bottom:4px">' + time;
                    if (height) header += '&nbsp;&nbsp;<span style="color:#f7931a;font-size:11px">' + height + '</span>';
                    header += '</div>';
                    return header + (p.marker || '') + ' ' + val;
                };
            }
            // Scale watermark font to chart width so it fits on mobile without
            // overflowing. ECharts graphic elements don't auto-scale, so we
            // compute a size here (8% of chart width, clamped to [20, 56] px).
            // Desktop charts (~700px+) land at the 56px cap; phone charts
            // (~340px) scale down to ~28px.
            if (opts.graphic && opts.graphic[0] && opts.graphic[0].style) {
                var chartW = el.clientWidth || window.innerWidth;
                var watermarkPx = Math.max(20, Math.min(56, Math.floor(chartW * 0.08)));
                opts.graphic[0].style.font = 'bold ' + watermarkPx + 'px Inter, system-ui, sans-serif';
            }
            // Same reason, different element: the dropped-point notice is a
            // single unwrapped line, about 350px at 11px, against a ~340px
            // phone chart, so it ran off both edges. ECharts text wraps only
            // when given an explicit width, and `overflow: break` is what
            // makes it wrap rather than clip.
            //
            // Wrapping costs vertical space the legend already occupies, so
            // the legend and the plot move down by the extra lines. Measured
            // rather than assumed: the width is the real client width, and the
            // line count comes from it.
            var notice = (opts.graphic || []).filter(function (g) {
                return g && g.id === 'log-scale-notice';
            })[0];
            if (notice && notice.style) {
                var availW = (el.clientWidth || window.innerWidth) - 16;
                notice.style.width = Math.max(140, availW);
                notice.style.overflow = 'break';
                notice.style.lineHeight = 14;
                // ~5.4px per character at 11px Inter. Only an estimate, so it
                // is used to decide how far to push, never to clip.
                var lines = Math.max(
                    1,
                    Math.ceil((notice.style.text || '').length * 5.4 / notice.style.width)
                );
                if (lines > 1) {
                    var push = (lines - 1) * 14;
                    if (opts.legend && !Array.isArray(opts.legend)) {
                        opts.legend.top = (opts.legend.top || 24) + push;
                    }
                    var grids = Array.isArray(opts.grid) ? opts.grid : (opts.grid ? [opts.grid] : []);
                    grids.forEach(function (g) {
                        if (typeof g.top === 'number') { g.top += push; }
                    });
                }
            }
            applyAxisSentinels(opts);
            applyTooltipSentinel(opts);
            applyMobileAdjustments(opts);
            el._chart.setOption(opts, { notMerge: true, lazyUpdate: true });
            // Activate the toolbox dataZoom brush by default on desktop so a
            // drag on the chart area immediately box-selects a zoom range,
            // no need to click the toolbox icon first (Glassnode-style UX).
            // Skipped on mobile because drag should pan the page, and the
            // toolbox is hidden there anyway (see applyMobileAdjustments).
            function activateZoomBrush() {
                if (window.innerWidth < 640 || !el._chart) return;
                el._chart.dispatchAction({
                    type: 'takeGlobalCursor',
                    key: 'dataZoomSelect',
                    dataZoomSelectActive: true
                });
            }
            activateZoomBrush();
            // Click-to-detail + brush co-existence. The brush intercepts
            // zrender click events, so we detect clicks ourselves by
            // measuring mousedown→mouseup movement on the container element.
            // A genuine click (tiny movement, short duration) triggers the
            // block-detail navigation; larger drags pass through to the
            // zoom brush. Also re-activate the brush after the user hits
            // "restore" (reset zoom) in the toolbox, since ECharts clears
            // the global cursor on restore.
            if (!el._clickRegistered) {
                el._clickRegistered = true;

                // Preferred path: let ECharts tell us which point was clicked.
                //
                // The fallback below reconstructs a data point from the cursor
                // pixel, and that cannot agree with the tooltip on a dense
                // scatter. The tooltip hit-tests in PIXEL space (block interval
                // is `trigger: 'item'` with `symbolSize: 5`), so it reports
                // whichever 5px symbol the cursor is inside. The fallback
                // converts the pixel to a timestamp and takes the nearest point
                // in VALUE space. Where several blocks share a few pixels the
                // cursor can sit inside block N's symbol while the
                // reconstructed timestamp is nearer block N+1, so the tooltip
                // said 965358 and the modal opened 965359, varying with a
                // pixel of mouse movement.
                //
                // Using the dataIndex ECharts hit-tested removes the
                // disagreement by construction rather than by tightening a
                // tolerance: it is the same point the tooltip just described.
                // This fires only when a series item is actually hit, so
                // clicks on empty grid still fall through.
                el._chart.on('click', function(params) {
                    var d = params && params.data;
                    if (!Array.isArray(d) || typeof d[2] !== 'number') return;
                    el._itemClickHeight = d[2];
                });

                // Re-activate the zoom brush after Reset-zoom (restore) fires,
                // which otherwise leaves the chart in a click-to-open-but-
                // can't-zoom state until the user clicks the toolbox zoom icon.
                el._chart.on('restore', activateZoomBrush);
            }

            // Bind DOM mousedown/mouseup click detection once per persistent DOM
            // element so lazy scroll-dispose + re-init never duplicates listeners.
            if (!el._domClickBound) {
                el._domClickBound = true;

                var resolveClick = function(e) {
                    if (!el._chart) return;
                    var exact = el._itemClickHeight;
                    el._itemClickHeight = undefined;
                    if (typeof exact === 'number') {
                        window.showBlockDetail(exact);
                        return;
                    }
                    var pointInPixel = [e.offsetX, e.offsetY];
                    if (!el._chart.containPixel('grid', pointInPixel)) return;
                    var xVal = el._chart.convertFromPixel({ seriesIndex: 0 }, pointInPixel)[0];
                    var model = el._chart.getOption();
                    if (!model.series || !model.series.length) return;
                    // Find the first series with height data (skip MA series which lack it)
                    var data = null;
                    for (var si = 0; si < model.series.length; si++) {
                        var sd = model.series[si].data;
                        if (sd && sd.length && Array.isArray(sd[0]) && sd[0].length >= 3) {
                            data = sd;
                            break;
                        }
                    }
                    if (!data) return;
                    // Nearest point by absolute distance, scanned linearly.
                    //
                    // Not a binary search: that requires timestamps to increase
                    // monotonically, and Bitcoin's do not. A block only has to
                    // beat the median of the previous 11 and stay within two
                    // hours of network time, so a later block can carry an
                    // earlier timestamp. Measured on the local chain: 15,974
                    // adjacent pairs run backwards, worst case 7,125 seconds,
                    // and 1,424 of those are above height 800,000, so this is
                    // ongoing rather than an early-chain artifact. A binary
                    // search over that could settle on the wrong block and open
                    // the wrong detail modal. Per-block series are capped at
                    // MAX_PER_BLOCK_RANGE points, so a full scan per click is
                    // a few thousand comparisons and imperceptible.
                    var best = 0, bestDist = Infinity;
                    for (var di = 0; di < data.length; di++) {
                        var pt = data[di];
                        if (!pt) continue;
                        var dist = Math.abs(pt[0] - xVal);
                        if (dist < bestDist) { bestDist = dist; best = di; }
                    }
                    var height = data[best][2];
                    if (typeof height === 'number') window.showBlockDetail(height);
                };

                var downX, downY, downT;
                el.addEventListener('mousedown', function(e) {
                    downX = e.offsetX;
                    downY = e.offsetY;
                    downT = Date.now();
                    el._itemClickHeight = undefined;
                });
                el.addEventListener('mouseup', function(e) {
                    if (downX === undefined) return;
                    var dx = Math.abs(e.offsetX - downX);
                    var dy = Math.abs(e.offsetY - downY);
                    var dt = Date.now() - downT;
                    downX = downY = downT = undefined;
                    // Click threshold: 5px movement, 400ms duration. Anything
                    // beyond that is a drag and belongs to the zoom brush.
                    if (dx >= 5 || dy >= 5 || dt >= 400) return;
                    if (!el._chart) return;
                    // Deferred by a tick so this does not depend on whether
                    // zrender's synchronous click dispatch runs before this
                    // listener. ECharts binds to the canvas and events bubble
                    // up to the container, so it should, but a one-tick wait
                    // makes the ordering irrelevant instead of assumed.
                    setTimeout(function() { resolveClick(e); }, 0);
                });
            }
        } catch(e) {
            // Suppress ECharts internal grid/layout errors during init
            // (harmless race in bar chart rendering: chart recovers)
            if (e && e.message && e.message.indexOf('properties of undefined') !== -1) return;
            console.error('Chart error:', e);
        }
    };

    window.disposeChartElement = function(el) {
        if (!el) return;
        _pendingChartUpdates.delete(el);
        if (el._resizeObs) { el._resizeObs.disconnect(); el._resizeObs = null; }
        if (el._chart) { el._chart.dispose(); el._chart = null; }
        if (_enterObserver) _enterObserver.unobserve(el);
        if (_exitObserver) _exitObserver.unobserve(el);
        el._lazyObserved = false;
        el._lazyVisible = false;
        el._clickRegistered = false;
        el._lastOptionJson = null;
        el._storedOptionJson = null;
        el._pendingJson = null;
    };

    window.disposeChart = function(elementId) {
        var el = document.getElementById(elementId);
        if (!el) return;
        window.disposeChartElement(el);
    };

    // Register click handler on a chart. When a data point is clicked,
    // calls showBlockDetail with the block height (stored as x-axis value
    // for time-series charts, or extracted from the data point).
    window.registerChartClick = function(elementId) {
        var el = document.getElementById(elementId);
        if (!el || !el._chart || el._clickRegistered) return;
        el._clickRegistered = true;
        el._chart.on('click', function(params) {
            if (params.data && Array.isArray(params.data) && params.data.length >= 3) {
                // [timestamp, value, height] format
                window.showBlockDetail(params.data[2]);
            }
        });
    };

    // Block detail modal: uses textContent (XSS-safe) instead of innerHTML
    function bdRow(label, value, cls) {
        var row = document.createElement('div');
        row.className = 'bd-row';
        var l = document.createElement('span');
        l.textContent = label;
        var v = document.createElement('span');
        v.textContent = value != null ? String(value) : '\u2014';
        if (cls) v.className = cls;
        row.appendChild(l);
        row.appendChild(v);
        return row;
    }
    function bdCopyRow(label, displayValue, copyValue) {
        var row = bdRow(label, displayValue, 'bd-hash bd-copy');
        var val = row.lastChild;
        val.title = 'Click to copy';
        val.addEventListener('click', function() {
            navigator.clipboard.writeText(copyValue);
            var orig = val.textContent;
            val.textContent = 'Copied!';
            val.classList.add('bd-copied');
            setTimeout(function() {
                val.textContent = orig;
                val.classList.remove('bd-copied');
            }, 1500);
        });
        return row;
    }
    function bdSection(title) {
        var s = document.createElement('div');
        s.className = 'bd-section';
        s.textContent = title;
        return s;
    }
    function bdDivider() {
        var d = document.createElement('div');
        d.className = 'bd-divider';
        return d;
    }

    var _blockDetailReqId = 0;
    var _txDetailReqId = 0;

    function copyToClipboard(text) {
        if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
            navigator.clipboard.writeText(String(text)).catch(function() {});
        }
    }

    window.showBlockDetail = function(height) {
        var reqId = ++_blockDetailReqId;
        fetch('/api/stats/blocks/' + height)
            .then(function(r) { return r.json(); })
            .then(function(b) {
                if (reqId !== _blockDetailReqId) return;
                if (!b || b.error) return;
                var modal = document.getElementById('block-detail-modal');
                if (!modal) return;

                var satsToBtc = function(sats) {
                    return (sats / 1e8).toFixed(8) + ' BTC';
                };
                var fmtSize = function(bytes) {
                    if (bytes == null) return '\u2014';
                    if (bytes >= 1000000) return (bytes / 1e6).toFixed(2) + ' MB';
                    if (bytes >= 1000) return (bytes / 1e3).toFixed(1) + ' kB';
                    return bytes + ' B';
                };
                var halvings = Math.floor(b.height / 210000);
                var subsidySats = halvings >= 64 ? 0 : Math.floor(5000000000 / Math.pow(2, halvings));
                var feesBtc = b.total_fees != null ? satsToBtc(b.total_fees) : '\u2014';
                var subsidyBtc = satsToBtc(subsidySats);
                var rewardBtc = b.total_fees != null ? satsToBtc(subsidySats + b.total_fees) : '\u2014';
                var bip54 = b.coinbase_locktime === b.height - 1 && b.coinbase_sequence !== 4294967295;
                var versionHex = '0x' + (b.version >>> 0).toString(16).padStart(8, '0');
                var hashVal = b.hash || 'N/A';
                var weightUtil = b.weight != null ? ((b.weight / 4000000) * 100).toFixed(1) + '%' : '\u2014';

                var body = document.getElementById('block-detail-body');
                body.textContent = '';

                // -- Landmark Block Callout (from HALL_OF_FAME when applicable) --
                if (Array.isArray(b.landmarks) && b.landmarks.length > 0) {
                    for (var li = 0; li < b.landmarks.length; li++) {
                        var lm = b.landmarks[li];
                        var lmColor = lm.color || '#f7931a';
                        var card = document.createElement('div');
                        card.style.cssText = 'margin-bottom:10px;padding:10px 12px;border-radius:10px;background:rgba(247,147,26,0.08);border:1px solid ' + lmColor + '55;';

                        var topRow = document.createElement('div');
                        topRow.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;font-family:monospace;font-size:10px;';
                        var catBadge = document.createElement('span');
                        catBadge.style.cssText = 'color:' + lmColor + ';font-weight:700;text-transform:uppercase;letter-spacing:0.06em;';
                        catBadge.textContent = '\u2605 ' + (lm.category || 'Landmark');
                        var dateSpan = document.createElement('span');
                        dateSpan.style.cssText = 'color:rgba(255,255,255,0.45);';
                        dateSpan.textContent = lm.date || '';
                        topRow.appendChild(catBadge);
                        topRow.appendChild(dateSpan);
                        card.appendChild(topRow);

                        var lmTitle = document.createElement('div');
                        lmTitle.style.cssText = 'font-weight:600;font-size:13px;color:#ffffff;margin-bottom:4px;';
                        lmTitle.textContent = lm.title || '';
                        card.appendChild(lmTitle);

                        var lmDesc = document.createElement('p');
                        lmDesc.style.cssText = 'margin:0;font-size:12px;line-height:1.5;color:rgba(255,255,255,0.78);';
                        lmDesc.textContent = lm.description || '';
                        card.appendChild(lmDesc);

                        var lmActions = document.createElement('div');
                        lmActions.style.cssText = 'display:flex;flex-wrap:wrap;align-items:center;gap:10px;margin-top:8px;font-size:11px;font-family:monospace;';
                        if (lm.txid) {
                            var txBtn = document.createElement('button');
                            txBtn.type = 'button';
                            txBtn.style.cssText = 'padding:3px 8px;border-radius:6px;background:rgba(247,147,26,0.18);border:1px solid rgba(247,147,26,0.45);color:#f7931a;cursor:pointer;font-size:11px;font-family:monospace;';
                            txBtn.textContent = 'Inspect featured transaction \u2192';
                            (function(featuredTxid) {
                                txBtn.addEventListener('click', function() {
                                    if (typeof window.closeBlockDetail === 'function') window.closeBlockDetail();
                                    if (typeof window.showTxDetail === 'function') window.showTxDetail(featuredTxid);
                                });
                            })(lm.txid);
                            lmActions.appendChild(txBtn);
                        }
                        var archLink = document.createElement('a');
                        archLink.href = lm.slug ? '/observatory/archives?category=all#' + lm.slug : '/observatory/archives';
                        archLink.style.cssText = 'color:rgba(247,147,26,0.9);text-decoration:none;';
                        archLink.textContent = 'Read in The Archives \u2192';
                        archLink.addEventListener('click', function(e) {
                            if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0) {
                                window.closeBlockDetail();
                            }
                        });
                        lmActions.appendChild(archLink);
                        card.appendChild(lmActions);

                        body.appendChild(card);
                    }
                }

                // -- Automatic Milestone Context Badges (retarget / fee > subsidy) --
                var badges = [];
                if (b.height > 0 && b.height % 2016 === 0) {
                    badges.push('Difficulty Retarget Block (Epoch #' + (b.height / 2016) + ')');
                }
                if (b.total_fees != null && subsidySats > 0 && b.total_fees > subsidySats) {
                    badges.push('Fees exceeded block subsidy');
                }
                if (b.size != null && b.size > 2200000) {
                    badges.push('Witness Mega-Block (' + fmtSize(b.size) + ')');
                }
                if (badges.length > 0) {
                    var badgeWrap = document.createElement('div');
                    badgeWrap.style.cssText = 'display:flex;flex-wrap:wrap;gap:6px;margin-bottom:8px;';
                    for (var bi = 0; bi < badges.length; bi++) {
                        var pill = document.createElement('span');
                        pill.style.cssText = 'padding:2px 8px;border-radius:999px;background:rgba(56,189,248,0.12);border:1px solid rgba(56,189,248,0.35);color:#38bdf8;font-size:10px;font-family:monospace;';
                        pill.textContent = badges[bi];
                        badgeWrap.appendChild(pill);
                    }
                    body.appendChild(badgeWrap);
                }

                // -- Block --
                body.appendChild(bdSection('Block'));
                body.appendChild(bdRow('Time', b.timestamp ? new Date(b.timestamp * 1000).toLocaleString() : '\u2014'));
                body.appendChild(bdCopyRow('Hash', hashVal.substring(0, 16) + '\u2026' + hashVal.slice(-8), hashVal));
                body.appendChild(bdRow('Miner', b.miner || 'Unknown'));
                body.appendChild(bdRow('Size', fmtSize(b.size)));
                body.appendChild(bdRow('Weight', b.weight != null ? b.weight.toLocaleString() + ' WU (' + weightUtil + ')' : '\u2014'));
                body.appendChild(bdRow('Transactions', b.tx_count != null ? b.tx_count.toLocaleString() : '\u2014'));
                if (b.input_count > 0)
                    body.appendChild(bdRow('Non-coinbase inputs / outputs', b.input_count.toLocaleString() + ' / ' + (b.output_count || 0).toLocaleString()));

                // -- Reward & Fees --
                body.appendChild(bdDivider());
                body.appendChild(bdSection('Reward & Fees'));
                body.appendChild(bdRow('Block Reward', rewardBtc));
                body.appendChild(bdRow('  Subsidy (Era ' + (halvings + 1) + ')', subsidyBtc));
                body.appendChild(bdRow('  Fees', feesBtc));
                body.appendChild(bdRow('Median Fee', b.median_fee != null ? b.median_fee.toLocaleString() + ' sats' : '\u2014'));
                var feeRate = (b.weighted_median_fee_rate != null && b.weighted_median_fee_rate > 0)
                    ? b.weighted_median_fee_rate
                    : b.median_fee_rate;
                body.appendChild(bdRow('Median fee rate', feeRate != null ? feeRate.toFixed(1) + ' sat/vB' : '\u2014'));
                body.appendChild(bdRow('Difficulty', b.difficulty != null ? (b.difficulty / 1e12).toFixed(2) + ' T' : '\u2014'));

                // -- Adoption --
                var hasAdoption = (b.segwit_spend_count || 0) > 0 || (b.p2tr_count || 0) > 0;
                if (hasAdoption) {
                    body.appendChild(bdDivider());
                    body.appendChild(bdSection('Adoption'));
                    if (b.segwit_spend_count > 0)
                        body.appendChild(bdRow('SegWit Txs', b.segwit_spend_count.toLocaleString()));
                    if (b.p2tr_count > 0)
                        body.appendChild(bdRow('Taproot outputs created', b.p2tr_count.toLocaleString()));
                }

                // -- Embedded Data --
                var hasEmbedded = (b.op_return_count || 0) > 0
                    || (b.inscription_count || 0) > 0
                    || (b.counterparty_count || 0) > 0
                    || (b.stamps_count || 0) > 0
                    || (b.omni_count || 0) > 0;
                if (hasEmbedded) {
                    body.appendChild(bdDivider());
                    body.appendChild(bdSection('Embedded Data'));
                    if (b.op_return_count > 0) {
                        body.appendChild(bdRow('OP_RETURN', (b.op_return_count).toLocaleString() + ' outputs'));
                        if (b.runes_count > 0)
                            body.appendChild(bdRow('  Runes', b.runes_count.toLocaleString() + ' (' + fmtSize(b.runes_bytes || 0) + ')'));
                        if (b.data_carrier_count > 0)
                            body.appendChild(bdRow('  Other OP_RETURN', b.data_carrier_count.toLocaleString() + ' (' + fmtSize(b.data_carrier_bytes || 0) + ')'));
                    }
                    if (b.inscription_count > 0) {
                        var inscBytes = (b.inscription_envelope_bytes && b.inscription_envelope_bytes > 0)
                            ? b.inscription_envelope_bytes
                            : (b.inscription_bytes || 0);
                        body.appendChild(bdRow('Inscriptions', b.inscription_count.toLocaleString() + ' (' + fmtSize(inscBytes) + ')'));
                    }
                    if (b.brc20_count > 0)
                        body.appendChild(bdRow('  BRC-20', b.brc20_count.toLocaleString()));
                    if (b.counterparty_count > 0)
                        body.appendChild(bdRow('Counterparty', b.counterparty_count.toLocaleString() + ' (' + fmtSize(b.counterparty_bytes || 0) + ')'));
                    if (b.stamps_count > 0)
                        body.appendChild(bdRow('Bitcoin Stamps', b.stamps_count.toLocaleString()));
                    if (b.omni_count > 0)
                        body.appendChild(bdRow('Omni Layer', b.omni_count.toLocaleString() + ' (' + fmtSize(b.omni_bytes || 0) + ')'));
                }

                // -- BIP Signaling (collapsible) --
                body.appendChild(bdDivider());
                var sigToggle = document.createElement('div');
                sigToggle.className = 'bd-section';
                sigToggle.style.cssText = 'cursor:pointer;user-select:none;display:flex;align-items:center;justify-content:space-between';
                var sigLabel = document.createElement('span');
                sigLabel.textContent = 'BIP Signaling';
                var sigArrow = document.createElement('span');
                sigArrow.textContent = '\u25B6';
                sigArrow.style.cssText = 'font-size:10px;color:rgba(255,255,255,0.3);transition:transform 0.2s';
                sigToggle.appendChild(sigLabel);
                sigToggle.appendChild(sigArrow);
                body.appendChild(sigToggle);

                var sigContent = document.createElement('div');
                sigContent.style.cssText = 'display:none;overflow:hidden';
                sigContent.appendChild(bdRow('BIP-54 coinbase pattern', bip54 ? '\u2713 Matches' : '\u2717 Does not match'));
                sigContent.appendChild(bdCopyRow('Block Version', versionHex, versionHex));
                body.appendChild(sigContent);

                sigToggle.addEventListener('click', function() {
                    var open = sigContent.style.display !== 'none';
                    sigContent.style.display = open ? 'none' : 'block';
                    sigArrow.style.transform = open ? '' : 'rotate(90deg)';
                });

                // -- Heartbeat EKG Anatomy (teaches how this block's numbers shape its spike) --
                body.appendChild(bdDivider());
                var ekgHeader = document.createElement('div');
                ekgHeader.className = 'bd-section';
                ekgHeader.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px';
                var ekgTitle = document.createElement('span');
                ekgTitle.textContent = 'Heartbeat EKG Anatomy';
                ekgHeader.appendChild(ekgTitle);
                if (window.location.pathname !== '/observatory/heartbeat') {
                    var hbLink = document.createElement('a');
                    hbLink.href = '/observatory/heartbeat?block=' + b.height;
                    hbLink.style.cssText = 'color:#f7931a;font-size:10px;text-transform:none;letter-spacing:normal;font-weight:500;text-decoration:none;opacity:0.85;transition:opacity 0.15s';
                    hbLink.textContent = 'View in Heartbeat \u2192';
                    hbLink.addEventListener('mouseenter', function() { hbLink.style.opacity = '1'; });
                    hbLink.addEventListener('mouseleave', function() { hbLink.style.opacity = '0.85'; });
                    hbLink.addEventListener('click', function(e) {
                        if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0) {
                            window.closeBlockDetail();
                        }
                    });
                    ekgHeader.appendChild(hbLink);
                }
                body.appendChild(ekgHeader);
                body.appendChild(bdRow('P Wave (Tx Volume)', b.tx_count != null ? b.tx_count.toLocaleString() + ' transactions' : '\u2014'));
                body.appendChild(bdRow('R Peak (Total Fees)', b.total_fees != null ? (b.total_fees / 1e8).toFixed(4) + ' BTC' : '\u2014'));
                body.appendChild(bdRow(
                    'T Wave (Fullness)',
                    weightUtil + (b.size != null && b.size > 2200000 ? ' \u00b7 mega-block boost' : '')
                ));

                // -- External link --
                body.appendChild(bdDivider());
                var link = document.createElement('div');
                link.style.cssText = 'text-align:center;padding-top:4px';
                var a = document.createElement('a');
                a.href = 'https://mempool.space/block/' + b.hash;
                a.target = '_blank';
                a.rel = 'noopener noreferrer';
                a.style.cssText = 'color:#f7931a;font-size:12px;opacity:0.7;transition:opacity 0.15s';
                a.textContent = 'View on mempool.space \u2192';
                a.addEventListener('mouseenter', function() { a.style.opacity = '1'; });
                a.addEventListener('mouseleave', function() { a.style.opacity = '0.7'; });
                link.appendChild(a);
                body.appendChild(link);

                var titleEl = document.getElementById('block-detail-title');
                titleEl.textContent = 'Block #' + b.height.toLocaleString();
                titleEl.className = 'text-white font-medium cursor-pointer hover:text-[#f7931a] transition-colors';
                titleEl.title = 'Click to copy height';
                titleEl.onclick = function() {
                    copyToClipboard(String(b.height));
                    var orig = titleEl.textContent;
                    titleEl.textContent = 'Copied!';
                    titleEl.style.color = '#22c55e';
                    setTimeout(function() {
                        titleEl.textContent = orig;
                        titleEl.style.color = '';
                    }, 1500);
                };
                modal.classList.remove('hidden');
            })
            .catch(function(e) { console.error('Block detail error:', e); });
    };

    window.closeBlockDetail = function() {
        _blockDetailReqId++;
        var modal = document.getElementById('block-detail-modal');
        if (modal) modal.classList.add('hidden');
        var tip = document.getElementById('btc-tooltip');
        if (tip) tip.classList.remove('visible');
    };

    // ── Transaction detail cache + polite hover prefetch ────
    var _txDetailCache = new Map();
    var _txDetailInFlight = new Map();
    var _txPrefetchTimer = null;
    var TX_DETAIL_CACHE_MAX = 64;
    var TX_DETAIL_CONFIRMED_TTL_MS = 60000;
    var TX_DETAIL_UNCONFIRMED_TTL_MS = 8000;

    function getCachedTxDetail(txid) {
        var entry = _txDetailCache.get(txid);
        if (!entry) return null;
        var ttl = entry.tx && entry.tx.confirmed ? TX_DETAIL_CONFIRMED_TTL_MS : TX_DETAIL_UNCONFIRMED_TTL_MS;
        if (Date.now() - entry.at > ttl) {
            _txDetailCache.delete(txid);
            return null;
        }
        return entry.tx;
    }

    function fetchTxDetailCached(txid) {
        var hit = getCachedTxDetail(txid);
        if (hit) return Promise.resolve(hit);
        if (_txDetailInFlight.has(txid)) return _txDetailInFlight.get(txid);
        var p = fetch('/api/stats/tx/' + txid)
            .then(function(r) { return r.ok ? r.json() : null; })
            .then(function(tx) {
                if (tx) {
                    if (_txDetailCache.size >= TX_DETAIL_CACHE_MAX) {
                        var oldestKey = _txDetailCache.keys().next().value;
                        if (oldestKey !== undefined) _txDetailCache.delete(oldestKey);
                    }
                    _txDetailCache.set(txid, { tx: tx, at: Date.now() });
                }
                return tx;
            })
            .catch(function() { return null; })
            .finally(function() { _txDetailInFlight.delete(txid); });
        _txDetailInFlight.set(txid, p);
        return p;
    }

    window.prefetchTxDetail = function(txid) {
        if (!txid || txid.length !== 64) return;
        if (getCachedTxDetail(txid) || _txDetailInFlight.has(txid)) return;
        fetchTxDetailCached(txid);
    };

    window.scheduleTxPrefetch = function(txid) {
        if (_txPrefetchTimer) {
            clearTimeout(_txPrefetchTimer);
            _txPrefetchTimer = null;
        }
        if (!txid || txid.length !== 64) return;
        if (getCachedTxDetail(txid) || _txDetailInFlight.has(txid)) return;
        _txPrefetchTimer = setTimeout(function() {
            _txPrefetchTimer = null;
            fetchTxDetailCached(txid);
        }, 100);
    };

    window.cancelTxPrefetch = function() {
        if (_txPrefetchTimer) {
            clearTimeout(_txPrefetchTimer);
            _txPrefetchTimer = null;
        }
    };

    // ── Transaction detail modal ────────────────────────────
    window.showTxDetail = function(txid, localData) {
        window.cancelTxPrefetch();
        var modal = document.getElementById('tx-detail-modal');
        if (!modal) return;
        var reqId = ++_txDetailReqId;

        var body = document.getElementById('tx-detail-body');
        body.textContent = '';

        var fmtSize = function(bytes) {
            if (bytes == null) return '\u2014';
            if (bytes >= 1000000) return (bytes / 1e6).toFixed(2) + ' MB';
            if (bytes >= 1000) return (bytes / 1e3).toFixed(1) + ' kB';
            return bytes + ' B';
        };

        var fmtFee = function(sats) {
            if (sats == null) return '\u2014';
            if (sats >= 100000) {
                return sats.toLocaleString() + ' sats (' + (sats / 1e8).toFixed(5) + ' BTC)';
            }
            return sats.toLocaleString() + ' sats';
        };

        var titleEl = document.getElementById('tx-detail-title');
        var shortTxid = txid.substring(0, 14) + '\u2026' + txid.slice(-12);
        titleEl.textContent = 'Transaction';
        titleEl.className = 'text-white font-semibold tracking-tight';

        var fmtTimestamp = function(ts) {
            if (!ts || !isFinite(ts) || ts <= 0) return null;
            var d = new Date(ts * 1000);
            var months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
            var hh = String(d.getHours()).padStart(2, '0');
            var mm = String(d.getMinutes()).padStart(2, '0');
            var ss = String(d.getSeconds()).padStart(2, '0');
            var ageSec = Math.max(0, Math.floor(Date.now() / 1000 - ts));
            var ageStr;
            if (ageSec < 60) ageStr = ageSec + 's ago';
            else if (ageSec < 3600) ageStr = Math.floor(ageSec / 60) + 'm ' + (ageSec % 60) + 's ago';
            else if (ageSec < 86400) ageStr = Math.floor(ageSec / 3600) + 'h ' + Math.floor((ageSec % 3600) / 60) + 'm ago';
            else if (ageSec < 365 * 86400) ageStr = Math.floor(ageSec / 86400) + 'd ' + Math.floor((ageSec % 86400) / 3600) + 'h ago';
            else ageStr = (ageSec / (365.25 * 86400)).toFixed(1) + 'y ago';

            var now = new Date();
            var sameYear = d.getFullYear() === now.getFullYear();
            var sameDay = sameYear
                && d.getMonth() === now.getMonth()
                && d.getDate() === now.getDate()
                && ageSec < 18 * 3600;
            var clock;
            if (sameDay) {
                clock = hh + ':' + mm + ':' + ss;
            } else if (sameYear) {
                clock = months[d.getMonth()] + ' ' + d.getDate() + ', ' + hh + ':' + mm + ':' + ss;
            } else {
                clock = months[d.getMonth()] + ' ' + d.getDate() + ', ' + d.getFullYear() + ', ' + hh + ':' + mm + ':' + ss;
            }
            return clock + ' (' + ageStr + ')';
        };

        var localFirstSeen = localData && (localData.firstSeen || localData.first_seen) ? (localData.firstSeen || localData.first_seen) : null;

        var fmtUsd = function(v) {
            if (v == null || !isFinite(v) || v <= 0) return null;
            if (v >= 1e9) return '$' + (v / 1e9).toFixed(2) + 'B';
            if (v >= 1e6) return '$' + (v / 1e6).toFixed(2) + 'M';
            if (v >= 1e3) return '$' + (v / 1e3).toFixed(1) + 'K';
            return '$' + v.toFixed(0);
        };

        var buildFooterLink = function() {
            var link = document.createElement('div');
            link.style.cssText = 'text-align:center;padding-top:4px';
            var a = document.createElement('a');
            a.href = 'https://mempool.space/tx/' + txid;
            a.target = '_blank';
            a.rel = 'noopener noreferrer';
            a.style.cssText = 'color:#f7931a;font-size:12px;opacity:0.85;transition:opacity 0.15s';
            a.textContent = 'View on mempool.space \u2192';
            a.addEventListener('mouseenter', function() { a.style.opacity = '1'; });
            a.addEventListener('mouseleave', function() { a.style.opacity = '0.85'; });
            link.appendChild(a);
            return link;
        };

        var appendBanners = function(container, landmarks, apiTx) {
            if (Array.isArray(landmarks) && landmarks.length > 0) {
                for (var li = 0; li < landmarks.length; li++) {
                    var lm = landmarks[li];
                    var lmColor = lm.color || '#f7931a';
                    var card = document.createElement('div');
                    card.style.cssText = 'margin-bottom:10px;padding:10px 12px;border-radius:10px;background:rgba(247,147,26,0.08);border:1px solid ' + lmColor + '55;';

                    var topRow = document.createElement('div');
                    topRow.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;font-family:monospace;font-size:10px;';
                    var catBadge = document.createElement('span');
                    catBadge.style.cssText = 'color:' + lmColor + ';font-weight:700;text-transform:uppercase;letter-spacing:0.06em;';
                    catBadge.textContent = '\u2605 ' + (lm.category || 'Landmark');
                    var dateSpan = document.createElement('span');
                    dateSpan.style.cssText = 'color:rgba(255,255,255,0.6);';
                    dateSpan.textContent = lm.date || '';
                    topRow.appendChild(catBadge);
                    topRow.appendChild(dateSpan);
                    card.appendChild(topRow);

                    var lmTitle = document.createElement('div');
                    lmTitle.style.cssText = 'font-weight:600;font-size:13px;color:#ffffff;margin-bottom:4px;';
                    lmTitle.textContent = lm.title || '';
                    card.appendChild(lmTitle);

                    var lmDesc = document.createElement('p');
                    lmDesc.style.cssText = 'margin:0;font-size:12px;line-height:1.5;color:rgba(255,255,255,0.82);';
                    lmDesc.textContent = lm.description || '';
                    card.appendChild(lmDesc);

                    if (window.location.pathname !== '/observatory/archives') {
                        var lmActions = document.createElement('div');
                        lmActions.style.cssText = 'margin-top:8px;font-size:11px;font-family:monospace;';
                        var archLink = document.createElement('a');
                        archLink.href = lm.slug ? '/observatory/archives?category=all#' + lm.slug : '/observatory/archives';
                        archLink.style.cssText = 'color:rgba(247,147,26,0.9);text-decoration:none;';
                        archLink.textContent = 'Read in The Archives \u2192';
                        archLink.addEventListener('click', function(e) {
                            if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0) {
                                window.closeTxDetail();
                            }
                        });
                        lmActions.appendChild(archLink);
                        card.appendChild(lmActions);
                    }
                    container.appendChild(card);
                }
            }

            // Merge Lookout metadata from `localData` (instant pre-fetch preview)
            // with `/api/stats/tx/{txid}` `tx.lookout` & full decoded `tx.op_return_text`
            // (so pre-backfill 200-char rows and modals opened outside The Lookout
            // still show complete OP_RETURN text, category tags, and v3 details).
            var lk = (apiTx && apiTx.lookout) ? apiTx.lookout : null;
            var resolvedTags = (localData && Array.isArray(localData.tags) && localData.tags.length > 0)
                ? localData.tags
                : null;
            if (!resolvedTags && lk && lk.notable_type) {
                var ntLabelMap = {
                    'quantum_safe': { label: 'PQ Script', color: '#2dd4bf' },
                    'tapscript_vm': { label: 'BitVM / Tapscript', color: '#818cf8' },
                    'dormant_coin': { label: 'Dormant Coin', color: '#fbbf24' },
                    'non_standard': { label: 'Non-Standard', color: '#fb7185' },
                    'whale': { label: 'Whale', color: '#f7931a' },
                    'large_inscription': { label: 'Inscription', color: '#f7931a' },
                    'consolidation': { label: 'Consolidation', color: '#f7931a' },
                    'fan_out': { label: 'Fan-out', color: '#f7931a' },
                    'fee_outlier': { label: 'Fee Outlier', color: '#f7931a' },
                    'op_return_msg': { label: 'Message', color: '#f7931a' }
                };
                var primaryMeta = ntLabelMap[lk.notable_type] || { label: String(lk.notable_type), color: '#f7931a' };
                resolvedTags = [primaryMeta];
                var lkFlags = lk.flags || 0;
                var secDefs = [
                    [1 << 22, 'quantum_safe'], [1 << 26, 'tapscript_vm'], [1 << 20, 'dormant_coin'], [1 << 21, 'non_standard'],
                    [1 << 1, 'fee_outlier'], [1 << 4, 'large_inscription'],
                    [1 << 6, 'op_return_msg'], [1 << 3, 'fan_out'], [1 << 2, 'consolidation'], [1 << 0, 'whale']
                ];
                for (var si = 0; si < secDefs.length; si++) {
                    if ((lkFlags & secDefs[si][0]) !== 0 && secDefs[si][1] !== lk.notable_type) {
                        var sm = ntLabelMap[secDefs[si][1]];
                        if (sm) resolvedTags.push({ label: sm.label, color: '#a3b5c7' });
                    }
                }
            }

            // Category badges row
            if (resolvedTags && resolvedTags.length > 0) {
                var tagRow = document.createElement('div');
                tagRow.style.cssText = 'display:flex;flex-wrap:wrap;gap:6px;margin-bottom:10px;';
                for (var ti = 0; ti < resolvedTags.length; ti++) {
                    var tg = resolvedTags[ti];
                    if (!tg || !tg.label) continue;
                    var tc = tg.color || '#f7931a';
                    var pill = document.createElement('span');
                    pill.style.cssText = 'padding:2px 8px;border-radius:9999px;font-family:monospace;font-size:11px;font-weight:700;background:' + tc + '22;color:' + tc + ';border:1px solid ' + tc + '55;';
                    pill.textContent = tg.label;
                    tagRow.appendChild(pill);
                }
                container.appendChild(tagRow);
            }

            // Compact Lookout v3 signal strip (Dormant Coin / Quantum-Safe / Non-Standard)
            var resolvedAgeBlocks = Number((localData && localData.coinAgeBlocks) || (lk && lk.coin_age_blocks) || 0);
            var resolvedNsReason = (localData && localData.nonstandardReason) || (lk && lk.nonstandard_reason) || null;
            var resolvedDetailMeta = (localData && localData.detailMeta) || (lk && lk.detail_meta) || null;
            if (resolvedAgeBlocks > 0 || resolvedNsReason || resolvedDetailMeta) {
                var lMeta = null;
                if (typeof resolvedDetailMeta === 'string' && resolvedDetailMeta.length > 0) {
                    try { lMeta = JSON.parse(resolvedDetailMeta); } catch (_) { lMeta = null; }
                } else if (resolvedDetailMeta && typeof resolvedDetailMeta === 'object') {
                    lMeta = resolvedDetailMeta;
                }

                var appendInfoLine = function(parent, label, valueNodeOrText, accentColor) {
                    var line = document.createElement('div');
                    line.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;font-family:monospace;font-size:11.5px;line-height:1.45;';
                    var k = document.createElement('span');
                    k.style.cssText = 'color:rgba(255,255,255,0.65);flex-shrink:0;';
                    k.textContent = label;
                    line.appendChild(k);
                    if (typeof valueNodeOrText === 'string') {
                        var v = document.createElement('span');
                        v.style.cssText = 'color:' + (accentColor || '#ffffff') + ';text-align:right;font-weight:600;';
                        v.textContent = valueNodeOrText;
                        line.appendChild(v);
                    } else if (valueNodeOrText) {
                        line.appendChild(valueNodeOrText);
                    }
                    parent.appendChild(line);
                };

                // 1. Dormant Coin details (age + clickable origin block + tier)
                var ageBlocks = resolvedAgeBlocks;
                if (ageBlocks > 0 || (lMeta && lMeta.dormant_tier)) {
                    var dBox = document.createElement('div');
                    dBox.style.cssText = 'margin-bottom:10px;padding:8px 11px;border-radius:10px;background:rgba(251,191,36,0.08);border:1px solid rgba(251,191,36,0.32);display:flex;flex-direction:column;gap:4px;';
                    var tierMap = {
                        'satoshi_coinbase': 'Satoshi-era Coinbase',
                        'p2pk_spend': 'P2PK Spend',
                        '10y_plus': '10y+ Dormant'
                    };
                    if (ageBlocks > 0) {
                        var yrs = ageBlocks / 52596;
                        var ageLabel = yrs >= 1 ? (yrs.toFixed(1) + 'y') : (Math.round(ageBlocks / 144) + 'd');
                        var tierTxt = (lMeta && lMeta.dormant_tier && tierMap[lMeta.dormant_tier]) ? (' \u00b7 ' + tierMap[lMeta.dormant_tier]) : '';
                        appendInfoLine(dBox, 'Dormant Age', ageLabel + ' (' + ageBlocks.toLocaleString() + ' blocks)' + tierTxt, '#fde68a');
                    }
                    if (lMeta && typeof lMeta.origin_height === 'number') {
                        var origWrap = document.createElement('span');
                        origWrap.style.cssText = 'display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;justify-content:flex-end;';
                        var origBtn = document.createElement('button');
                        origBtn.type = 'button';
                        origBtn.style.cssText = 'color:#fbbf24;font-family:monospace;font-size:11.5px;font-weight:600;background:none;border:none;padding:0;cursor:pointer;text-decoration:underline;';
                        origBtn.textContent = '#' + lMeta.origin_height.toLocaleString();
                        (function(oh) {
                            origBtn.addEventListener('click', function() {
                                if (typeof window.closeTxDetail === 'function') window.closeTxDetail();
                                if (typeof window.showBlockDetail === 'function') window.showBlockDetail(oh);
                            });
                        })(lMeta.origin_height);
                        origWrap.appendChild(origBtn);
                        if (typeof lMeta.dormant_sats === 'number' && lMeta.dormant_sats > 0) {
                            var amtSpan = document.createElement('span');
                            amtSpan.style.cssText = 'color:rgba(255,255,255,0.75);font-size:11px;';
                            amtSpan.textContent = '(' + (lMeta.dormant_sats / 1e8).toFixed(4) + ' BTC)';
                            origWrap.appendChild(amtSpan);
                        }
                        appendInfoLine(dBox, 'Origin Block', origWrap);
                    }
                    container.appendChild(dBox);
                }

                // 2. Experimental PQ script / BitVM Tapscript hash-ladder details
                if (lMeta && lMeta.pq_family) {
                    var isTapscriptVm = lMeta.pq_family === 'tapscript_hash_ladder';
                    var qBox = document.createElement('div');
                    qBox.style.cssText = isTapscriptVm
                        ? 'margin-bottom:10px;padding:8px 11px;border-radius:10px;background:rgba(129,140,248,0.08);border:1px solid rgba(129,140,248,0.34);display:flex;flex-direction:column;gap:4px;'
                        : 'margin-bottom:10px;padding:8px 11px;border-radius:10px;background:rgba(45,212,191,0.08);border:1px solid rgba(45,212,191,0.32);display:flex;flex-direction:column;gap:4px;';
                    var pqLabel = isTapscriptVm ? 'Tapscript Hash-Ladder'
                        : lMeta.pq_family === 'grind_pq_p2wsh' ? 'Grind-PQ P2WSH'
                        : lMeta.pq_family === 'pqb_v1' ? 'PQB v1'
                        : lMeta.pq_family === 'hash_sig_pq' ? 'Hash-Sig PQ' : String(lMeta.pq_family);
                    appendInfoLine(
                        qBox,
                        isTapscriptVm ? 'BitVM / Tapscript' : 'Experimental PQ Script',
                        pqLabel,
                        isTapscriptVm ? '#c7d2fe' : '#99f6e4'
                    );
                    var pqParts = [];
                    if (typeof lMeta.pq_script_bytes === 'number') pqParts.push(lMeta.pq_script_bytes.toLocaleString() + ' B');
                    if (typeof lMeta.pq_op_count === 'number') pqParts.push(lMeta.pq_op_count.toLocaleString() + ' ops');
                    if (typeof lMeta.pq_hash_ops === 'number' && lMeta.pq_hash_ops > 0) pqParts.push(lMeta.pq_hash_ops + ' hash ops');
                    if (pqParts.length > 0) {
                        appendInfoLine(qBox, 'Script Profile', pqParts.join(' \u00b7 '), 'rgba(255,255,255,0.88)');
                    }
                    container.appendChild(qBox);
                }

                // 3. Non-Standard policy violation details
                var nsList = (lMeta && Array.isArray(lMeta.ns_reasons) && lMeta.ns_reasons.length > 0)
                    ? lMeta.ns_reasons
                    : (resolvedNsReason ? [resolvedNsReason] : []);
                if (nsList.length > 0) {
                    var nsLabels = {
                        'taproot_annex': 'Taproot Annex',
                        'unknown_tapleaf': 'Unknown Tapleaf',
                        'op_success': 'OP_SUCCESS',
                        'unknown_witness_v': 'Unknown Witness Ver',
                        'nonstandard_script': 'Non-Std Script',
                        'bare_multisig_gt3': 'Bare Multisig >3',
                        'oversized_weight': '>400k WU',
                        'p2wsh_policy': 'P2WSH Policy',
                        'invalid_version': 'Unusual Version',
                        'undersized_tx': '<65B Stripped',
                        'scriptsig_policy': 'ScriptSig Policy',
                        'zero_fee_solo': '0-Fee Out-of-Band'
                    };
                    var prettyNs = nsList.map(function(code) { return nsLabels[code] || String(code); }).join(', ');
                    var nsBox = document.createElement('div');
                    nsBox.style.cssText = 'margin-bottom:10px;padding:8px 11px;border-radius:10px;background:rgba(251,113,133,0.08);border:1px solid rgba(251,113,133,0.32);display:flex;flex-direction:column;gap:4px;';
                    appendInfoLine(nsBox, 'Policy Violation', prettyNs, '#fecdd3');
                    container.appendChild(nsBox);
                }
            }

            // Decoded OP_RETURN message callout (strictly textContent, never innerHTML).
            // Prefer the full Core-decoded `apiTx.op_return_text` when longer than any
            // cached/pre-backfill `localData.opReturnText` string.
            var resolvedOpRet = '';
            var candidates = [
                apiTx && apiTx.op_return_text ? String(apiTx.op_return_text) : '',
                localData && localData.opReturnText ? String(localData.opReturnText) : '',
                lk && lk.op_return_text ? String(lk.op_return_text) : ''
            ];
            for (var ci = 0; ci < candidates.length; ci++) {
                if (candidates[ci].length > resolvedOpRet.length) {
                    resolvedOpRet = candidates[ci];
                }
            }
            if (resolvedOpRet) {
                var msgBox = document.createElement('div');
                msgBox.style.cssText = 'margin-bottom:12px;padding:10px 12px;border-radius:10px;background:rgba(255,165,0,0.08);border:1px solid rgba(255,165,0,0.35);';
                var msgHead = document.createElement('div');
                msgHead.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:6px;font-family:monospace;font-size:10px;text-transform:uppercase;letter-spacing:0.06em;color:#ffa500;';
                var msgLabel = document.createElement('span');
                msgLabel.textContent = 'OP_RETURN Message';
                var copyMsgBtn = document.createElement('button');
                copyMsgBtn.type = 'button';
                copyMsgBtn.style.cssText = 'padding:2px 7px;border-radius:5px;background:rgba(255,165,0,0.16);border:1px solid rgba(255,165,0,0.35);color:#ffd599;cursor:pointer;font-family:monospace;font-size:10px;';
                copyMsgBtn.textContent = 'Copy';
                (function(rawMsg, btn) {
                    btn.addEventListener('click', function() {
                        copyToClipboard(rawMsg);
                        btn.textContent = 'Copied!';
                        setTimeout(function() { btn.textContent = 'Copy'; }, 1400);
                    });
                })(resolvedOpRet, copyMsgBtn);
                msgHead.appendChild(msgLabel);
                msgHead.appendChild(copyMsgBtn);
                msgBox.appendChild(msgHead);

                var msgBody = document.createElement('div');
                msgBody.style.cssText = 'font-family:monospace;font-size:12px;line-height:1.5;color:#ffffff;white-space:pre-wrap;word-break:break-word;max-height:240px;overflow-y:auto;';
                msgBody.textContent = resolvedOpRet;
                msgBox.appendChild(msgBody);
                container.appendChild(msgBox);
            }
        };

        var makeCopyIcon = function() {
            var ns = 'http://www.w3.org/2000/svg';
            var svg = document.createElementNS(ns, 'svg');
            svg.setAttribute('width', '12');
            svg.setAttribute('height', '12');
            svg.setAttribute('viewBox', '0 0 24 24');
            svg.setAttribute('fill', 'none');
            svg.setAttribute('stroke', 'currentColor');
            svg.setAttribute('stroke-width', '2');
            svg.style.cssText = 'flex-shrink:0;opacity:0.65;transition:opacity 0.15s';
            var rect = document.createElementNS(ns, 'rect');
            rect.setAttribute('x', '9');
            rect.setAttribute('y', '9');
            rect.setAttribute('width', '13');
            rect.setAttribute('height', '13');
            rect.setAttribute('rx', '2');
            rect.setAttribute('ry', '2');
            var path = document.createElementNS(ns, 'path');
            path.setAttribute('d', 'M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1');
            svg.appendChild(rect);
            svg.appendChild(path);
            return svg;
        };

        var buildIoCard = function(inItems, totalIn, outItems, totalOut) {
            var hasIn = Array.isArray(inItems) && inItems.length > 0;
            var hasOut = Array.isArray(outItems) && outItems.length > 0;
            if (!hasIn && !hasOut) return null;

            var tIn = totalIn || (hasIn ? inItems.length : 0);
            var tOut = totalOut || (hasOut ? outItems.length : 0);
            var startOpen = (hasIn ? inItems.length : 0) + (hasOut ? outItems.length : 0) <= 8;

            var card = document.createElement('div');
            card.style.cssText = 'border-radius:10px;background:rgba(255,255,255,0.03);border:1px solid rgba(255,255,255,0.14);overflow:hidden;margin-top:4px;';

            var toggle = document.createElement('button');
            toggle.type = 'button';
            toggle.style.cssText = 'width:100%;display:flex;align-items:center;justify-content:space-between;gap:8px;padding:7px 10px;background:none;border:none;color:rgba(255,255,255,0.92);font-family:monospace;font-size:11px;cursor:pointer;text-align:left;';
            var lbl = document.createElement('span');
            lbl.textContent = 'Inputs & Outputs (' + tIn.toLocaleString() + ' \u2192 ' + tOut.toLocaleString() + ')';
            var arrow = document.createElement('span');
            arrow.textContent = startOpen ? '\u25BE' : '\u25B8';
            arrow.style.cssText = 'font-size:10px;color:rgba(255,255,255,0.75);';
            toggle.appendChild(lbl);
            toggle.appendChild(arrow);
            card.appendChild(toggle);

            var panel = document.createElement('div');
            panel.style.cssText = (startOpen ? 'display:block;' : 'display:none;')
                + 'padding:6px 10px 10px;border-top:1px solid rgba(255,255,255,0.10);max-height:240px;overflow-y:auto;';

            var appendGroup = function(groupTitle, items, totalCount, addTopGap) {
                if (!Array.isArray(items) || items.length === 0) return;
                var wrap = document.createElement('div');
                if (addTopGap) wrap.style.marginTop = '10px';

                var hdr = document.createElement('div');
                hdr.style.cssText = 'font-family:monospace;font-size:10px;font-weight:700;text-transform:uppercase;letter-spacing:0.06em;color:rgba(255,255,255,0.82);margin-bottom:4px;';
                hdr.textContent = groupTitle + ' (' + (totalCount || items.length).toLocaleString() + ')';
                wrap.appendChild(hdr);

                for (var i = 0; i < items.length; i++) {
                    var it = items[i];
                    var st = (it && it.script_type) ? String(it.script_type) : null;
                    var rawLabel = (it && it.label) ? String(it.label) : '';
                    var showLabel = rawLabel.length > 0 && rawLabel !== st;
                    var displayLabel = rawLabel.length > 28
                        ? (rawLabel.substring(0, 14) + '\u2026' + rawLabel.slice(-10))
                        : rawLabel;
                    var valStr = (it && it.value != null)
                        ? (it.value / 1e8).toFixed(8) + ' BTC'
                        : '--';

                    var row = document.createElement('div');
                    row.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;padding:4px 0;'
                        + (i < items.length - 1 ? 'border-bottom:1px solid rgba(255,255,255,0.06);' : '');

                    var left = document.createElement('div');
                    left.style.cssText = 'display:flex;align-items:center;gap:6px;min-width:0;overflow:hidden;';

                    if (st) {
                        var badge = document.createElement('span');
                        badge.style.cssText = 'padding:1px 5px;border-radius:4px;background:rgba(255,255,255,0.08);border:1px solid rgba(255,255,255,0.16);font-family:monospace;font-size:9px;font-weight:600;color:rgba(255,255,255,0.82);white-space:nowrap;flex-shrink:0;';
                        badge.textContent = st;
                        left.appendChild(badge);
                    }

                    if (it && it.copy && showLabel) {
                        var copyBtn = document.createElement('button');
                        copyBtn.type = 'button';
                        copyBtn.setAttribute('data-tip', 'Click to copy: ' + it.copy);
                        copyBtn.style.cssText = 'display:inline-flex;align-items:center;gap:5px;min-width:0;background:none;border:none;padding:0;color:rgba(255,255,255,0.85);font-family:monospace;font-size:11px;cursor:pointer;text-align:left;';
                        var txtSpan = document.createElement('span');
                        txtSpan.style.cssText = 'overflow:hidden;text-overflow:ellipsis;white-space:nowrap;';
                        txtSpan.textContent = displayLabel;
                        var iconSlot = document.createElement('span');
                        iconSlot.style.cssText = 'display:inline-flex;align-items:center;flex-shrink:0;';
                        iconSlot.appendChild(makeCopyIcon());
                        copyBtn.appendChild(txtSpan);
                        copyBtn.appendChild(iconSlot);
                        (function(btn, slot, fullCopy) {
                            btn.addEventListener('mouseenter', function() { btn.style.color = '#ffffff'; });
                            btn.addEventListener('mouseleave', function() { btn.style.color = 'rgba(255,255,255,0.85)'; });
                            btn.addEventListener('click', function() {
                                copyToClipboard(fullCopy);
                                slot.textContent = 'Copied';
                                slot.style.color = '#22c55e';
                                slot.style.fontSize = '9px';
                                slot.style.fontWeight = '600';
                                setTimeout(function() {
                                    slot.textContent = '';
                                    slot.style.color = '';
                                    slot.style.fontSize = '';
                                    slot.style.fontWeight = '';
                                    slot.appendChild(makeCopyIcon());
                                }, 1400);
                            });
                        })(copyBtn, iconSlot, it.copy);
                        left.appendChild(copyBtn);
                    } else if (showLabel) {
                        var plain = document.createElement('span');
                        plain.style.cssText = 'font-family:monospace;font-size:11px;color:rgba(255,255,255,0.8);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;';
                        plain.setAttribute('data-tip', rawLabel);
                        plain.textContent = displayLabel;
                        left.appendChild(plain);
                    }

                    var right = document.createElement('span');
                    right.style.cssText = 'font-family:monospace;font-size:11px;color:rgba(255,255,255,0.94);font-variant-numeric:tabular-nums;white-space:nowrap;flex-shrink:0;';
                    right.textContent = valStr;

                    row.appendChild(left);
                    row.appendChild(right);
                    wrap.appendChild(row);
                }

                if (totalCount && totalCount > items.length) {
                    var more = document.createElement('div');
                    more.style.cssText = 'font-size:10px;color:rgba(255,255,255,0.55);padding-top:4px;font-family:monospace;';
                    more.textContent = '+ ' + (totalCount - items.length).toLocaleString() + ' more (see mempool.space)';
                    wrap.appendChild(more);
                }

                panel.appendChild(wrap);
            };

            appendGroup('Inputs', inItems, tIn, false);
            appendGroup('Outputs', outItems, tOut, hasIn);

            toggle.addEventListener('click', function() {
                var open = panel.style.display !== 'none';
                panel.style.display = open ? 'none' : 'block';
                arrow.textContent = open ? '\u25B8' : '\u25BE';
            });

            card.appendChild(panel);
            return card;
        };

        var loadingRow = null;
        var renderFullTx = function(tx) {
                // Rebuild cleanly into unified, logically grouped sections (no duplicates)
                body.textContent = '';
                appendBanners(body, tx.landmarks, tx);
                body.appendChild(bdCopyRow('TXID', shortTxid, txid));

                // -- Confirmation --
                body.appendChild(bdDivider());
                body.appendChild(bdSection('Confirmation'));
                var statusRow = document.createElement('div');
                statusRow.className = 'bd-row';
                var statusLbl = document.createElement('span');
                statusLbl.className = 'bd-label';
                statusLbl.textContent = 'Status';
                var statusRight = document.createElement('span');
                statusRight.style.cssText = 'display:inline-flex;align-items:center;gap:8px;flex-wrap:wrap;justify-content:flex-end;';
                var statusVal = document.createElement('span');
                statusVal.className = 'bd-val';
                if (tx.replaced) {
                    statusVal.textContent = 'Replaced via RBF';
                    statusVal.style.color = '#f7931a';
                } else if (tx.confirmed) {
                    statusVal.textContent = 'Confirmed';
                    statusVal.style.color = '#22c55e';
                } else {
                    statusVal.textContent = 'Unconfirmed (Mempool)';
                    statusVal.style.color = '#f7931a';
                }
                statusRight.appendChild(statusVal);
                var onHeartbeat = typeof window !== 'undefined'
                    && window.location
                    && window.location.pathname.indexOf('/observatory/heartbeat') === 0;
                if (!onHeartbeat) {
                    var hbLink = document.createElement('a');
                    hbLink.href = '/observatory/heartbeat?tx=' + encodeURIComponent(txid);
                    hbLink.setAttribute('data-tip', 'Locate and pin this transaction on the Heartbeat canvas');
                    hbLink.style.cssText = 'display:inline-flex;align-items:center;gap:3px;padding:1px 8px;border-radius:9999px;font-family:var(--font-inter),sans-serif;font-size:11px;font-weight:500;color:#f7931a;background:rgba(247,147,26,0.10);border:1px solid rgba(247,147,26,0.35);text-decoration:none;transition:background 0.15s,border-color 0.15s;white-space:nowrap;';
                    hbLink.textContent = 'See on Heartbeat \u2192';
                    hbLink.addEventListener('mouseenter', function() {
                        hbLink.style.background = 'rgba(247,147,26,0.20)';
                        hbLink.style.borderColor = 'rgba(247,147,26,0.65)';
                    });
                    hbLink.addEventListener('mouseleave', function() {
                        hbLink.style.background = 'rgba(247,147,26,0.10)';
                        hbLink.style.borderColor = 'rgba(247,147,26,0.35)';
                    });
                    hbLink.addEventListener('click', function(e) {
                        if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0) {
                            window.closeTxDetail();
                        }
                    });
                    statusRight.appendChild(hbLink);
                }
                statusRow.appendChild(statusLbl);
                statusRow.appendChild(statusRight);
                body.appendChild(statusRow);

                if (tx.replaced && tx.rbf && tx.rbf.final_txid) {
                    var repRow = document.createElement('div');
                    repRow.className = 'bd-row';
                    var repLbl = document.createElement('span');
                    repLbl.className = 'bd-label';
                    repLbl.textContent = 'Replaced By';
                    var repBtn = document.createElement('button');
                    repBtn.type = 'button';
                    repBtn.style.cssText = 'color:#f7931a;font-family:monospace;font-size:12px;background:rgba(247,147,26,0.12);border:1px solid rgba(247,147,26,0.4);border-radius:6px;padding:2px 8px;cursor:pointer;';
                    var finId = String(tx.rbf.final_txid);
                    repBtn.setAttribute('data-tip', 'Inspect replacement ' + finId);
                    repBtn.textContent = finId.substring(0, 10) + '\u2026' + finId.slice(-6) + ' \u2192';
                    (function(nextId) {
                        repBtn.addEventListener('click', function() {
                            window.showTxDetail(nextId);
                        });
                    })(finId);
                    repRow.appendChild(repLbl);
                    repRow.appendChild(repBtn);
                    body.appendChild(repRow);
                    if (tx.rbf.final_status === 'confirmed' && tx.rbf.final_block_height) {
                        var fbRow = document.createElement('div');
                        fbRow.className = 'bd-row';
                        var fbLbl = document.createElement('span');
                        fbLbl.className = 'bd-label';
                        fbLbl.textContent = 'Replacement Block';
                        var fbBtn = document.createElement('button');
                        fbBtn.type = 'button';
                        fbBtn.style.cssText = 'color:#22c55e;font-family:monospace;font-size:12px;background:none;border:none;padding:0;cursor:pointer;text-decoration:underline;';
                        fbBtn.textContent = '#' + Number(tx.rbf.final_block_height).toLocaleString();
                        (function(heightNum) {
                            fbBtn.addEventListener('click', function() {
                                if (typeof window.closeTxDetail === 'function') window.closeTxDetail();
                                if (typeof window.showBlockDetail === 'function') window.showBlockDetail(heightNum);
                            });
                        })(Number(tx.rbf.final_block_height));
                        fbRow.appendChild(fbLbl);
                        fbRow.appendChild(fbBtn);
                        body.appendChild(fbRow);
                    }
                    if (tx.rbf.replaced_at) {
                        var rt = fmtTimestamp(tx.rbf.replaced_at);
                        if (rt) body.appendChild(bdRow('Replaced At', rt));
                    }
                }

                if (tx.confirmed) {
                    if (tx.confirmations) {
                        body.appendChild(bdRow('Confirmations', tx.confirmations.toLocaleString()));
                    }
                    var bh = tx.block_height != null ? tx.block_height : (localData && localData.confirmedHeight != null ? localData.confirmedHeight : null);
                    if (bh != null) {
                        var bRow = document.createElement('div');
                        bRow.className = 'bd-row';
                        var bLbl = document.createElement('span');
                        bLbl.className = 'bd-label';
                        bLbl.textContent = 'Block';
                        var bBtn = document.createElement('button');
                        bBtn.type = 'button';
                        bBtn.style.cssText = 'color:#f7931a;font-family:monospace;font-size:12px;background:none;border:none;padding:0;cursor:pointer;text-decoration:underline;';
                        bBtn.textContent = '#' + Number(bh).toLocaleString();
                        (function(heightNum) {
                            bBtn.addEventListener('click', function() {
                                if (typeof window.closeTxDetail === 'function') window.closeTxDetail();
                                if (typeof window.showBlockDetail === 'function') window.showBlockDetail(heightNum);
                            });
                        })(Number(bh));
                        bRow.appendChild(bLbl);
                        bRow.appendChild(bBtn);
                        body.appendChild(bRow);
                    }
                    if (tx.block_time) {
                        var bt = fmtTimestamp(tx.block_time);
                        if (bt) body.appendChild(bdRow('Block Time', bt));
                    }
                }
                var fsTs = localFirstSeen || tx.first_seen;
                if (fsTs) {
                    var fsStr = fmtTimestamp(fsTs);
                    if (fsStr) body.appendChild(bdRow('First Seen', fsStr));
                }

                // -- Value & Fees --
                body.appendChild(bdDivider());
                body.appendChild(bdSection('Value & Fees'));
                var effSats = (localData && localData.effectiveValue > 0) ? localData.effectiveValue : null;
                var rawSats = (localData && localData.value > 0) ? localData.value : tx.total_output;
                var effUsd = localData
                    ? ((localData.effectiveValueUsd > 0) ? localData.effectiveValueUsd : localData.valueUsd)
                    : null;
                if (effSats != null && rawSats != null && effSats < rawSats) {
                    var uSuf = fmtUsd(effUsd);
                    body.appendChild(bdRow('Effective Value', (effSats / 1e8).toFixed(8) + ' BTC' + (uSuf ? ' (' + uSuf + ')' : '')));
                    body.appendChild(bdRow('Total Output', (rawSats / 1e8).toFixed(8) + ' BTC'));
                } else if (rawSats != null) {
                    var uSuf2 = fmtUsd(effUsd);
                    body.appendChild(bdRow('Total Output', (rawSats / 1e8).toFixed(8) + ' BTC' + (uSuf2 ? ' (' + uSuf2 + ')' : '')));
                }
                if (localData && localData.matchedOutputValue > 0) {
                    body.appendChild(bdRow('Round Target', (localData.matchedOutputValue / 1e8).toFixed(8) + ' BTC'));
                }
                if (tx.total_input && tx.total_input > 0) {
                    body.appendChild(bdRow('Total Input', (tx.total_input / 1e8).toFixed(8) + ' BTC'));
                }
                if (!tx.is_coinbase) {
                    var feeVal = tx.fee_known ? tx.fee : (localData && localData.fee != null ? localData.fee : null);
                    if (feeVal != null) {
                        body.appendChild(bdRow('Fee', fmtFee(feeVal)));
                    }
                    var rateVal = tx.fee_known ? tx.fee_rate : (localData && localData.feeRate != null ? localData.feeRate : null);
                    if (rateVal != null) {
                        body.appendChild(bdRow('Fee Rate', Number(rateVal).toFixed(1) + ' sat/vB'));
                    }
                }

                // -- Technical --
                body.appendChild(bdDivider());
                body.appendChild(bdSection('Technical'));
                var vsizeVal = tx.vsize || (localData && localData.vsize) || null;
                if (vsizeVal) body.appendChild(bdRow('Virtual Size', vsizeVal.toLocaleString() + ' vB'));
                if (tx.size) body.appendChild(bdRow('Size', fmtSize(tx.size)));
                if (tx.weight) body.appendChild(bdRow('Weight', tx.weight.toLocaleString() + ' WU'));
                if (tx.inputs != null && tx.outputs != null) {
                    body.appendChild(bdRow('Inputs & Outputs', tx.inputs.toLocaleString() + ' in / ' + tx.outputs.toLocaleString() + ' out'));
                }
                if (tx.version != null) {
                    var verStr = tx.version === 3 ? 'v3 (TRUC)' : ('v' + tx.version);
                    body.appendChild(bdRow('Version', verStr));
                }
                if (tx.locktime && tx.locktime > 0) {
                    var ltStr = tx.locktime < 500000000
                        ? ('Block #' + tx.locktime.toLocaleString())
                        : new Date(tx.locktime * 1000).toLocaleString();
                    body.appendChild(bdRow('Locktime', ltStr));
                }
                if (tx.features && tx.features.length > 0) {
                    body.appendChild(bdRow('Features', tx.features.join(' \u00b7 ')));
                }
                if (localData && localData.inscriptionBytes > 0) {
                    var mimeTxt = localData.inscriptionMime ? ' \u00b7 ' + localData.inscriptionMime : '';
                    body.appendChild(bdRow('Inscription', fmtSize(localData.inscriptionBytes) + mimeTxt));
                }
                if (localData && localData.witnessBytes > 0) {
                    body.appendChild(bdRow('Witness Data', fmtSize(localData.witnessBytes)));
                }

                // -- RBF Replacement Timeline (shown for replaced txs & winning replacements) --
                if (tx.rbf && Array.isArray(tx.rbf.timeline) && tx.rbf.timeline.length > 1) {
                    var rbf = tx.rbf;
                    body.appendChild(bdDivider());
                    body.appendChild(bdSection('RBF Replacement Timeline (' + rbf.timeline.length + ' versions)'));
                    var listWrap = document.createElement('div');
                    listWrap.style.cssText = 'display:flex;flex-direction:column;gap:5px;margin-top:4px;';
                    for (var hi = 0; hi < rbf.timeline.length; hi++) {
                        var hop = rbf.timeline[hi];
                        var hopId = String(hop.txid || '');
                        var isCur = hopId.toLowerCase() === String(txid).toLowerCase();
                        var isLast = hi === rbf.timeline.length - 1;
                        var hRate = (hop.fee != null && hop.vsize > 0) ? (hop.fee / hop.vsize) : null;
                        var hRateStr = hRate != null
                            ? ((hRate < 1 ? hRate.toFixed(2) : hRate.toFixed(1)) + ' sat/vB')
                            : '--';
                        var hStatus = !isLast
                            ? 'Replaced'
                            : (rbf.final_status === 'confirmed'
                                ? (rbf.final_block_height ? ('#' + Number(rbf.final_block_height).toLocaleString()) : 'Confirmed')
                                : (rbf.final_status === 'unconfirmed' ? 'Active' : 'Latest'));
                        var hopBtn = document.createElement('button');
                        hopBtn.type = 'button';
                        hopBtn.style.cssText = isCur
                            ? 'display:flex;align-items:center;justify-content:space-between;gap:8px;width:100%;padding:5px 8px;border-radius:6px;background:rgba(247,147,26,0.16);border:1px solid rgba(247,147,26,0.48);color:#ffffff;font-family:monospace;font-size:11px;text-align:left;cursor:default;'
                            : 'display:flex;align-items:center;justify-content:space-between;gap:8px;width:100%;padding:5px 8px;border-radius:6px;background:rgba(255,255,255,0.04);border:1px solid rgba(255,255,255,0.12);color:rgba(255,255,255,0.82);font-family:monospace;font-size:11px;text-align:left;cursor:pointer;';
                        hopBtn.title = 'Inspect v' + (hi + 1) + ' (' + hopId + ')';
                        var leftSpan = document.createElement('span');
                        leftSpan.textContent = 'v' + (hi + 1) + ' \u00b7 ' + hopId.substring(0, 8) + '\u2026' + hopId.slice(-6);
                        var rightSpan = document.createElement('span');
                        var rColor = !isLast
                            ? 'rgba(255,255,255,0.65)'
                            : ((rbf.final_status === 'confirmed' || rbf.final_status === 'unconfirmed') ? '#22c55e' : '#f7931a');
                        rightSpan.style.cssText = 'color:' + rColor + ';';
                        rightSpan.textContent = hRateStr + ' \u00b7 ' + hStatus;
                        hopBtn.appendChild(leftSpan);
                        hopBtn.appendChild(rightSpan);
                        if (!isCur) {
                            (function(targetTxid) {
                                hopBtn.addEventListener('click', function() {
                                    window.showTxDetail(targetTxid);
                                });
                            })(hopId);
                        }
                        listWrap.appendChild(hopBtn);
                    }
                    body.appendChild(listWrap);
                }

                // -- Mempool Package & Lineage (unconfirmed parent/child chains) --
                if (tx.lineage) {
                    var lin = tx.lineage;
                    var pkgVsize = Math.max(lin.ancestor_vsize || 0, lin.descendant_vsize || 0);
                    body.appendChild(bdDivider());
                    body.appendChild(bdSection('Mempool Package & Lineage'));
                    body.appendChild(bdRow('Package Size', (lin.ancestor_count || 1) + ' anc \u00b7 ' + (lin.descendant_count || 1) + ' desc (' + pkgVsize.toLocaleString() + ' vB)'));
                    if (lin.effective_fee_rate != null) {
                        var effNum = Number(lin.effective_fee_rate);
                        var effFmt = effNum < 1 ? effNum.toFixed(2) : effNum.toFixed(1);
                        var tagNote = lin.cpfp_boosted
                            ? ' (CPFP boosted)'
                            : (lin.paying_for_parent ? ' (paying for parent)' : '');
                        body.appendChild(bdRow('Effective Mining Rate', effFmt + ' sat/vB' + tagNote));
                    }
                    var appendRelPills = function(labelText, list, accentBg, accentBorder, accentColor, arrowPrefix) {
                        if (!Array.isArray(list) || list.length === 0) return;
                        var wrap = document.createElement('div');
                        wrap.style.cssText = 'margin-top:6px;';
                        var lbl = document.createElement('div');
                        lbl.style.cssText = 'font-size:10px;font-weight:600;text-transform:uppercase;letter-spacing:0.05em;color:' + accentColor + ';margin-bottom:4px;';
                        lbl.textContent = labelText + ' (' + list.length + ')';
                        wrap.appendChild(lbl);
                        var pills = document.createElement('div');
                        pills.style.cssText = 'display:flex;flex-wrap:wrap;gap:5px;';
                        for (var ri = 0; ri < list.length; ri++) {
                            var relTx = String(list[ri]);
                            var rBtn = document.createElement('button');
                            rBtn.type = 'button';
                            rBtn.style.cssText = 'padding:2px 7px;border-radius:6px;background:' + accentBg + ';border:1px solid ' + accentBorder + ';color:' + accentColor + ';font-family:monospace;font-size:11px;cursor:pointer;';
                            rBtn.title = 'Inspect ' + relTx;
                            rBtn.textContent = arrowPrefix + ' ' + relTx.substring(0, 8) + '\u2026' + relTx.slice(-6);
                            (function(nextTxid) {
                                rBtn.addEventListener('click', function() {
                                    window.showTxDetail(nextTxid);
                                });
                            })(relTx);
                            pills.appendChild(rBtn);
                        }
                        wrap.appendChild(pills);
                        body.appendChild(wrap);
                    };
                    appendRelPills('Unconfirmed Parents', lin.parents, 'rgba(56,189,248,0.14)', 'rgba(56,189,248,0.38)', '#7dd3fc', '\u2191');
                    appendRelPills('Unconfirmed Children', lin.children, 'rgba(52,211,153,0.14)', 'rgba(52,211,153,0.38)', '#6ee7b7', '\u2193');
                }

                // -- Inputs & Outputs (unified bordered disclosure card) --
                var ioCard = buildIoCard(tx.input_items, tx.inputs, tx.output_items, tx.outputs);
                if (ioCard) {
                    body.appendChild(bdDivider());
                    body.appendChild(ioCard);
                }

                // -- Footer --
                body.appendChild(bdDivider());
                body.appendChild(buildFooterLink());
        };

        var cachedTx = getCachedTxDetail(txid);
        if (cachedTx) {
            renderFullTx(cachedTx);
            modal.classList.remove('hidden');
            return;
        }

        // Immediate preview while /api/stats/tx/{txid} loads (reuses in-flight hover prefetch if any)
        appendBanners(body, null);
        body.appendChild(bdCopyRow('TXID', shortTxid, txid));
        if (localData) {
            if (localData.fee != null)
                body.appendChild(bdRow('Fee', fmtFee(localData.fee)));
            if (localData.feeRate != null)
                body.appendChild(bdRow('Fee Rate', localData.feeRate.toFixed(1) + ' sat/vB'));
            if (localData.vsize != null)
                body.appendChild(bdRow('Virtual Size', localData.vsize.toLocaleString() + ' vB'));
            var initEffSats = localData.effectiveValue && localData.effectiveValue > 0 ? localData.effectiveValue : localData.value;
            var initEffUsd = localData.effectiveValueUsd && localData.effectiveValueUsd > 0 ? localData.effectiveValueUsd : localData.valueUsd;
            if (initEffSats != null && initEffSats > 0) {
                var initUsd = fmtUsd(initEffUsd);
                body.appendChild(bdRow('Value', (initEffSats / 1e8).toFixed(8) + ' BTC' + (initUsd ? ' (' + initUsd + ')' : '')));
            }
            if (localFirstSeen) {
                var lfs = fmtTimestamp(localFirstSeen);
                if (lfs) body.appendChild(bdRow('First Seen', lfs));
            }
        }
        loadingRow = bdRow('', 'Loading transaction details...');
        body.appendChild(bdDivider());
        body.appendChild(loadingRow);
        body.appendChild(bdDivider());
        body.appendChild(buildFooterLink());

        modal.classList.remove('hidden');

        fetchTxDetailCached(txid)
            .then(function(tx) {
                if (reqId !== _txDetailReqId) return;
                if (!tx) {
                    if (loadingRow && loadingRow.parentNode) loadingRow.lastChild.textContent = 'Transaction details unavailable';
                    return;
                }
                renderFullTx(tx);
            })
            .catch(function() {
                if (reqId !== _txDetailReqId) return;
                if (loadingRow && loadingRow.parentNode) loadingRow.lastChild.textContent = 'Transaction details unavailable';
            });
    };

    window.closeTxDetail = function() {
        _txDetailReqId++;
        var modal = document.getElementById('tx-detail-modal');
        if (modal) modal.classList.add('hidden');
        var tip = document.getElementById('btc-tooltip');
        if (tip) tip.classList.remove('visible');
    };

    // Close open detail modals on browser Back/Forward navigation
    window.addEventListener('popstate', function() {
        window.closeBlockDetail();
        window.closeTxDetail();
    });

    // Global Escape key handler for modals
    document.addEventListener('keydown', function(e) {
        if (e.key === 'Escape') {
            // Close block detail modal if open
            var modal = document.getElementById('block-detail-modal');
            if (modal && !modal.classList.contains('hidden')) {
                window.closeBlockDetail();
            }
            // Close tx detail modal if open
            var txModal = document.getElementById('tx-detail-modal');
            if (txModal && !txModal.classList.contains('hidden')) {
                window.closeTxDetail();
            }
        }
    });

    // Re-apply mobile adjustments on device rotation / resize
    var _resizeTimer;
    window.addEventListener('resize', function() {
        clearTimeout(_resizeTimer);
        _resizeTimer = setTimeout(function() {
            var charts = document.querySelectorAll('[id^="chart-"], [id="mempool-gauge"]');
            charts.forEach(function(el) {
                if (!el._chart) return;
                el._chart.resize();
                // Re-apply full option with mobile adjustments if we have stored JSON
                if (el._storedOptionJson) {
                    el._lastOptionJson = null; // force re-apply
                    window.setChartOption(el.id, el._storedOptionJson);
                }
            });
        }, 250);
    });

    // Scroll to #anchor on page load (for shareable chart links and drawer navigation).
    // Retries up to 5 times since charts render lazily after hydration.
    if (window.location.hash) {
        var _hashScrollAttempts = 0;
        function _tryHashScroll() {
            var id = window.location.hash.substring(1);
            var el = document.getElementById('card-' + id) || document.getElementById(id);
            if (el) {
                var rect = el.getBoundingClientRect();
                var offset = window.scrollY + rect.top - 80;
                window.scrollTo({ top: offset, behavior: 'smooth' });
            } else if (_hashScrollAttempts < 5) {
                _hashScrollAttempts++;
                setTimeout(_tryHashScroll, 1000);
            }
        }
        setTimeout(_tryHashScroll, 800);
    }
    // CSV export: extract data from an ECharts instance and trigger download.
    // PNG export for the single-chart view. The ECharts toolbox is hidden
    // below 640px by applyMobileAdjustments, so on a phone this is the only
    // image export that exists.
    window.downloadChartPNG = function(chartId, title) {
        var el = document.getElementById(chartId);
        if (!el || !el._chart) return;
        var url = el._chart.getDataURL({
            type: 'png',
            pixelRatio: 2,
            backgroundColor: '#0d2137'
        });
        // Prefixed, because a saved chart travels: it gets pasted into a
        // thread with no link back, and the filename is the only thing on it
        // that says where it came from. The toolbox's save tool did this and
        // this replaced it, so dropping the prefix would have been a quiet
        // regression rather than a change anyone decided on.
        var name = (title || 'chart').replace(/[^a-z0-9]+/gi, '-')
            .replace(/^-|-$/g, '').toLowerCase();
        var a = document.createElement('a');
        a.href = url;
        a.download = 'wehodlbtc_' + name + '.png';
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
    };

    // JSON export, for anyone who would otherwise parse our CSV. Same series
    // selection as the CSV path: overlay series sit on yAxisIndex >= 1 and are
    // excluded, so a download matches the metric the page is about rather than
    // whatever was toggled on beside it.
    window.downloadChartJSON = function(chartId, title, range) {
        var el = document.getElementById(chartId);
        if (!el || !el._chart) return;
        var option = el._chart.getOption();
        if (!option || !option.series) return;

        var series = option.series.filter(function(s) {
            return !s.yAxisIndex || s.yAxisIndex === 0;
        });
        if (series.length === 0) return;

        var isCategory = option.xAxis && option.xAxis[0] &&
            option.xAxis[0].type === 'category';
        var labels = (isCategory && option.xAxis[0].data) || [];

        var payload = {
            metric: title,
            range: range,
            source: 'wehodlbtc.com',
            exported_at: new Date().toISOString(),
            series: series.map(function(s) {
                return {
                    name: s.name || 'series',
                    points: (s.data || []).map(function(d, i) {
                        // Per-block series carry [ts, value, height]; daily
                        // series carry bare numbers with dates on the axis.
                        if (Array.isArray(d)) {
                            var p = { x: d[0], value: d[1] };
                            if (d.length > 2) p.height = d[2];
                            return p;
                        }
                        return { x: labels[i] !== undefined ? labels[i] : i, value: d };
                    })
                };
            })
        };

        var name = (title || 'chart').replace(/[^a-z0-9]+/gi, '-')
            .replace(/^-|-$/g, '').toLowerCase();
        var blob = new Blob([JSON.stringify(payload, null, 2)],
            { type: 'application/json' });
        var url = URL.createObjectURL(blob);
        var a = document.createElement('a');
        a.href = url;
        a.download = name + '.json';
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
        URL.revokeObjectURL(url);
    };

    function csvEscapeCell(val) {
        if (val == null) return '';
        var s = String(val);
        if (s.indexOf(',') !== -1 || s.indexOf('"') !== -1 || s.indexOf('\n') !== -1 || s.indexOf('\r') !== -1) {
            return '"' + s.replace(/"/g, '""') + '"';
        }
        return s;
    }

    function unwrapChartDatum(d) {
        if (d != null && typeof d === 'object' && !Array.isArray(d) && 'value' in d) {
            return d.value;
        }
        return d;
    }

    window.downloadChartCSV = function(chartId, title, range) {
        var el = document.getElementById(chartId);
        if (!el || !el._chart) return;

        var option = el._chart.getOption();
        if (!option || !option.series || !option.xAxis) return;

        // Filter out overlay series (price, chain size use yAxisIndex >= 1)
        var series = option.series.filter(function(s) {
            return !s.yAxisIndex || s.yAxisIndex === 0;
        });
        if (series.length === 0) return;

        var xAxis0 = option.xAxis[0] || {};
        var isCategory = xAxis0.type === 'category';
        var isTime = xAxis0.type === 'time';
        var rows = [];

        if (isCategory) {
            // Daily/category mode: labels from xAxis.data, values from series.data
            var dates = xAxis0.data || [];
            var header = ['date'].concat(series.map(function(s) { return s.name || ''; }));
            rows.push(header.map(csvEscapeCell).join(','));
            for (var i = 0; i < dates.length; i++) {
                var row = [dates[i]];
                for (var j = 0; j < series.length; j++) {
                    var raw = series[j].data ? unwrapChartDatum(series[j].data[i]) : null;
                    if (Array.isArray(raw)) raw = raw.length >= 2 ? raw[1] : raw[0];
                    row.push(raw != null ? raw : '');
                }
                rows.push(row.map(csvEscapeCell).join(','));
            }
        } else {
            // Time-series ([timestamp_ms, value, height]) or numeric scatter ([x, value, height])
            var xCol = isTime ? 'timestamp' : (xAxis0.name || 'x');
            var header = [xCol, 'height'].concat(series.map(function(s) { return s.name || ''; }));
            rows.push(header.map(csvEscapeCell).join(','));

            // Use first series for x/height reference
            var ref = series[0].data || [];
            for (var i = 0; i < ref.length; i++) {
                var point = unwrapChartDatum(ref[i]);
                if (!point || !Array.isArray(point)) continue;
                var xVal = point[0];
                if (isTime && typeof xVal === 'number' && isFinite(xVal)) {
                    xVal = new Date(xVal).toISOString();
                }
                var height = point.length >= 3 ? point[2] : '';
                var row = [xVal, height];
                for (var j = 0; j < series.length; j++) {
                    var sp = series[j].data ? unwrapChartDatum(series[j].data[i]) : null;
                    if (sp != null && Array.isArray(sp) && sp.length >= 2) {
                        row.push(sp[1] != null ? sp[1] : '');
                    } else if (sp != null && !Array.isArray(sp)) {
                        row.push(sp);
                    } else {
                        row.push('');
                    }
                }
                rows.push(row.map(csvEscapeCell).join(','));
            }
        }

        var csv = rows.join('\n');
        var blob = new Blob([csv], { type: 'text/csv;charset=utf-8' });
        var url = URL.createObjectURL(blob);
        var a = document.createElement('a');
        a.href = url;
        a.download = title.replace(/[^a-zA-Z0-9]/g, '_') + '_' + range.toUpperCase() + '.csv';
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
        URL.revokeObjectURL(url);
    };

    // Generic client-side text file download helper (CSV / JSON exports from Observatory tables).
    window.downloadTextFile = function(filename, mime, content) {
        try {
            var blob = new Blob([String(content || '')], { type: mime || 'text/plain;charset=utf-8' });
            var url = URL.createObjectURL(blob);
            var a = document.createElement('a');
            a.href = url;
            a.download = filename || 'export.txt';
            document.body.appendChild(a);
            a.click();
            document.body.removeChild(a);
            setTimeout(function() { URL.revokeObjectURL(url); }, 1000);
        } catch (e) {}
    };
    // ── Custom tooltip system (data-tip) ──────────────────────────
    // Appends a single tooltip element to <body> so it's never clipped
    // by overflow:hidden ancestors. Shows on hover (desktop) and tap (mobile).
    (function() {
        var tip = document.createElement('div');
        tip.id = 'btc-tooltip';
        document.body.appendChild(tip);

        var isMobile = 'ontouchstart' in window;
        var activeEl = null;

        function renderTooltipText(raw) {
            tip.textContent = '';
            var blocks = String(raw).split('\n\n');
            if (blocks.length <= 1) {
                tip.textContent = raw;
                return;
            }
            for (var i = 0; i < blocks.length; i++) {
                var div = document.createElement('div');
                if (i === 0) {
                    div.className = 'btc-tip-body';
                } else if (i === blocks.length - 1) {
                    div.className = 'btc-tip-meta';
                } else {
                    div.className = 'btc-tip-note';
                }
                div.textContent = blocks[i];
                tip.appendChild(div);
            }
        }

        function show(el) {
            var text = el.getAttribute('data-tip');
            if (!text) return;
            renderTooltipText(text);
            tip.dataset.rawTip = text;
            tip.classList.add('visible');
            activeEl = el;
            position(el);
        }

        function hide() {
            tip.classList.remove('visible');
            activeEl = null;
        }

        function stickyTopClearance() {
            var nav = document.querySelector('header, nav');
            if (!nav) return 72;
            var r = nav.getBoundingClientRect();
            return r.bottom > 0 ? Math.max(72, Math.ceil(r.bottom) + 8) : 72;
        }

        function position(el) {
            if (window.innerWidth <= 640) return; // mobile uses fixed CSS positioning
            var rect = el.getBoundingClientRect();
            if (rect.width === 0 && rect.height === 0) {
                hide();
                return;
            }
            var tipW = tip.offsetWidth;
            var tipH = tip.offsetHeight;
            var targetCx = rect.left + rect.width / 2;
            var left = targetCx - tipW / 2;
            // Clamp horizontally inside viewport
            if (left < 12) left = 12;
            if (left + tipW > window.innerWidth - 12) left = window.innerWidth - 12 - tipW;
            // Flip below when opening upward would collide with the sticky navbar / advisory banner
            var minTop = stickyTopClearance();
            var top = rect.top - tipH - 10;
            var placeBelow = top < minTop && (rect.bottom + 10 + tipH <= window.innerHeight - 12);
            if (placeBelow) {
                top = rect.bottom + 10;
                tip.classList.add('tip-below');
            } else {
                top = Math.max(12, top);
                tip.classList.remove('tip-below');
            }
            var arrowX = Math.max(16, Math.min(tipW - 16, targetCx - left));
            tip.style.setProperty('--tip-arrow-x', Math.round(arrowX) + 'px');
            tip.style.left = Math.round(left) + 'px';
            tip.style.top = Math.round(top) + 'px';
        }

        // Event delegation on document
        // Guard: e.target may be a text node or SVG that lacks .closest()
        function findTip(e) {
            var t = e.target;
            if (!t || !t.closest) return null;
            return t.closest('[data-tip]:not([data-tip=""])');
        }

        document.addEventListener('mouseenter', function(e) {
            if (activeEl && !activeEl.isConnected) hide();
            var el = findTip(e);
            if (el) show(el);
        }, true);

        document.addEventListener('mouseleave', function(e) {
            var el = findTip(e);
            if (el && el === activeEl) hide();
        }, true);

        document.addEventListener('pointermove', function(e) {
            if (!activeEl) return;
            if (!activeEl.isConnected) { hide(); return; }
            if (e.target && e.target.closest && !e.target.closest('[data-tip]:not([data-tip=""])')) {
                hide();
            }
        }, { passive: true });

        document.addEventListener('focusin', function(e) {
            var el = findTip(e);
            if (el) show(el);
        }, true);

        document.addEventListener('focusout', function(e) {
            var el = findTip(e);
            if (el && el === activeEl) hide();
        }, true);

        document.addEventListener('keydown', function(e) {
            if (e && e.key === 'Escape' && activeEl) hide();
        }, true);

        // Mobile: tap to show on informational elements (skip interactive buttons/links
        // so tapping a Fee Band spotlight or Copy button doesn't also pop a bottom toast)
        if (isMobile) {
            document.addEventListener('touchstart', function(e) {
                var el = findTip(e);
                if (el && el.tagName !== 'BUTTON' && el.tagName !== 'A') {
                    if (activeEl === el) { hide(); return; }
                    show(el);
                } else {
                    hide();
                }
            }, { passive: true });
        }

        // After any click, hide if the hovered element was removed (e.g. closing a
        // panel/modal) or refresh its text if `data-tip` changed (e.g. toggling spotlight).
        document.addEventListener('click', function() {
            if (!activeEl) return;
            setTimeout(function() {
                if (!activeEl) return;
                if (!activeEl.isConnected) { hide(); return; }
                var nextText = activeEl.getAttribute('data-tip');
                if (!nextText) { hide(); return; }
                if (tip.dataset.rawTip !== nextText) {
                    renderTooltipText(nextText);
                    tip.dataset.rawTip = nextText;
                    position(activeEl);
                }
            }, 0);
        }, true);

        // Reposition or hide on any scroll (capture: true catches inner scrollable panels)
        document.addEventListener('scroll', function() {
            if (!activeEl) return;
            if (!activeEl.isConnected) { hide(); return; }
            var r = activeEl.getBoundingClientRect();
            if (r.bottom < 0 || r.top > window.innerHeight || (r.width === 0 && r.height === 0)) {
                hide();
                return;
            }
            position(activeEl);
        }, { passive: true, capture: true });
    })();

})();
