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
                        if (el._zoomTimer) { clearTimeout(el._zoomTimer); el._zoomTimer = null; }
                        if (el._polishRaf) { cancelAnimationFrame(el._polishRaf); el._polishRaf = null; }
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
            el._resizeObs = new ResizeObserver(function() {
                if (el._chart) {
                    el._chart.resize();
                    _scheduleChartVisualPolish(el);
                }
            });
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
            _prepareOverlayAndStackPolish(el, opts);
            el._chart.setOption(opts, { notMerge: true, lazyUpdate: true });
            // Because `notMerge: true` resets ECharts' DataZoom to 0..100% without
            // emitting a `datazoom` event (including after lazy scroll-dispose re-init),
            // notify any registered single-chart zoom handler so KPIs stay synced.
            if (typeof chartZoomHandlers[el.id] === 'function') {
                try { chartZoomHandlers[el.id](0, 100, NaN, NaN); } catch (_) {}
            }
            _scheduleChartVisualPolish(el);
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
                el._chart.on('restore', function() {
                    activateZoomBrush();
                    _scheduleChartVisualPolish(el);
                    var h = chartZoomHandlers[el.id];
                    if (typeof h === 'function') {
                        try { h(0, 100, NaN, NaN); } catch (_) {}
                    }
                });

                // Re-evaluate sub-pixel stacked band fill when the user toggles
                // or isolates bands in the legend (e.g. isolating Taproot in
                // Dec 2019 rescales the y-axis and restores its fill).
                el._chart.on('legendselectchanged', function() {
                    _scheduleChartVisualPolish(el);
                });

                // Throttled ECharts dataZoom -> WASM bridge + overlay/stack
                // visual polish (collision thinning & sub-pixel sliver check).
                el._chart.on('datazoom', function() {
                    if (el._zoomTimer) clearTimeout(el._zoomTimer);
                    el._zoomTimer = setTimeout(function() {
                        el._zoomTimer = null;
                        if (!el._chart) return;
                        _scheduleChartVisualPolish(el);
                        var h = chartZoomHandlers[el.id];
                        if (typeof h !== 'function') return;
                        try {
                            var opt = el._chart.getOption();
                            var dz = opt && opt.dataZoom && opt.dataZoom[0];
                            if (!dz) return;
                            var sPct = typeof dz.start === 'number' && isFinite(dz.start) ? dz.start : 0;
                            var ePct = typeof dz.end === 'number' && isFinite(dz.end) ? dz.end : 100;
                            var sVal = typeof dz.startValue === 'number' && isFinite(dz.startValue) ? dz.startValue : NaN;
                            var eVal = typeof dz.endValue === 'number' && isFinite(dz.endValue) ? dz.endValue : NaN;
                            h(sPct, ePct, sVal, eVal);
                        } catch (_) {}
                    }, 60);
                });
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

    function _escapeChartHtml(s) {
        return String(s == null ? '' : s)
            .replace(/&/g, '&amp;')
            .replace(/</g, '&lt;')
            .replace(/>/g, '&gt;')
            .replace(/"/g, '&quot;')
            .replace(/'/g, '&#39;');
    }

    function _extractSeriesMaxPositive(data, startPct, endPct) {
        if (!Array.isArray(data) || data.length === 0) return 0;
        var sPct = typeof startPct === 'number' && isFinite(startPct) ? Math.max(0, Math.min(100, startPct)) : 0;
        var ePct = typeof endPct === 'number' && isFinite(endPct) ? Math.max(0, Math.min(100, endPct)) : 100;
        var lo = Math.floor((sPct / 100) * (data.length - 1));
        var hi = Math.ceil((ePct / 100) * (data.length - 1));
        if (hi < lo) { var tmp = lo; lo = hi; hi = tmp; }
        var maxV = 0;
        for (var i = lo; i <= hi && i < data.length; i++) {
            var pt = data[i];
            var v = null;
            if (typeof pt === 'number') {
                v = pt;
            } else if (Array.isArray(pt) && typeof pt[1] === 'number') {
                v = pt[1];
            } else if (pt && typeof pt === 'object') {
                if (typeof pt.value === 'number') v = pt.value;
                else if (Array.isArray(pt.value) && typeof pt.value[1] === 'number') v = pt.value[1];
            }
            if (typeof v === 'number' && isFinite(v) && v > maxV) maxV = v;
        }
        return maxV;
    }

    function _resolveGridHorizontalBounds(chart, totalWidth) {
        var left = 0;
        var right = totalWidth;
        try {
            var opt = chart.getOption();
            var g = opt && Array.isArray(opt.grid) ? opt.grid[0] : (opt && opt.grid);
            if (g) {
                var parseDim = function(val, fallback) {
                    if (typeof val === 'number' && isFinite(val)) return val;
                    if (typeof val === 'string' && val.endsWith('%')) {
                        var pct = parseFloat(val);
                        if (isFinite(pct)) return (pct / 100) * totalWidth;
                    }
                    return fallback;
                };
                left = parseDim(g.left, 0);
                right = totalWidth - parseDim(g.right, 0);
            }
        } catch (_) {}
        return [Math.max(0, left), Math.min(totalWidth, Math.max(left, right))];
    }

    function _prepareOverlayAndStackPolish(el, opts) {
        el._rawMarkLineData = null;
        el._lastMarkLineVisKey = null;
        el._stackedBaseMeta = [];
        el._lastStackSuppressKey = null;

        if (!opts || !Array.isArray(opts.series)) return;

        for (var i = 0; i < opts.series.length; i++) {
            var s = opts.series[i];
            if (!s) continue;
            // Interactive hover tooltip + collision-thinning snapshot for event markers.
            // `trigger: 'item'` is required so ECharts invokes markLine tooltips even
            // when the parent chart uses `tooltip: { trigger: 'axis' }`.
            if (s.name === 'Event markers' && s.markLine && Array.isArray(s.markLine.data)) {
                s.markLine.tooltip = {
                    show: true,
                    trigger: 'item',
                    backgroundColor: 'rgba(10,25,41,0.96)',
                    borderColor: 'rgba(255,255,255,0.18)',
                    textStyle: { color: '#fff', fontSize: 12 },
                    formatter: function(params) {
                        var d = (params && params.data) || {};
                        var rawDate = d._date || '';
                        // Combine co-located same-day markers (e.g. Halving #4 + Runes Launch
                        // on 2024-04-20) into one tooltip card sorted by priority descending.
                        var group = [];
                        if (rawDate && el._rawMarkLineData && el._rawMarkLineData.length) {
                            for (var gi = 0; gi < el._rawMarkLineData.length; gi++) {
                                var m = el._rawMarkLineData[gi];
                                if (m && m._date === rawDate) group.push(m);
                            }
                            group.sort(function(left, right) {
                                return (right._priority || 0) - (left._priority || 0);
                            });
                        }
                        if (!group.length) group = [d];

                        var html = '<div style="line-height:1.45">';
                        for (var mi = 0; mi < group.length; mi++) {
                            var item = group[mi];
                            var color = (item.lineStyle && item.lineStyle.color) || '#f7931a';
                            var cat = _escapeChartHtml(item._category || 'Marker');
                            var label = _escapeChartHtml(item._fullLabel || item.name || '');
                            var marginTop = mi > 0 ? 'margin-top:6px;padding-top:6px;border-top:1px solid rgba(255,255,255,0.12);' : '';
                            html += '<div style="' + marginTop + '">';
                            html += '<div style="font-size:10px;text-transform:uppercase;letter-spacing:0.06em;color:' + _escapeChartHtml(color) + ';font-weight:600">' + cat + '</div>';
                            html += '<div style="font-size:12px;font-weight:600;color:#fff;margin-top:1px">' + label + '</div>';
                            html += '</div>';
                        }
                        if (rawDate) {
                            html += '<div style="font-size:11px;color:rgba(255,255,255,0.75);font-family:monospace;margin-top:4px">' + _escapeChartHtml(rawDate) + ' UTC</div>';
                        }
                        html += '</div>';
                        return html;
                    }
                };
                el._rawMarkLineData = s.markLine.data.map(function(item) {
                    return Object.assign({}, item, {
                        label: item.label ? Object.assign({}, item.label) : { show: true }
                    });
                });
            }
            // Snapshot stacked bands with areaStyle for zoomed & sub-pixel sliver suppression.
            // Default `opacity: 1` explicitly so `notMerge: false` restore never leaves
            // `opacity: 0` sticky on builders like `Subsidy vs Fees` that omit `opacity`.
            if (s.stack && s.areaStyle && Array.isArray(s.data)) {
                var maxV = _extractSeriesMaxPositive(s.data, 0, 100);
                if (maxV > 0) {
                    el._stackedBaseMeta.push({
                        name: s.name,
                        stack: s.stack,
                        yAxisIndex: s.yAxisIndex || 0,
                        data: s.data,
                        origAreaStyle: Object.assign({ opacity: 1 }, s.areaStyle),
                        origLineWidth: (s.lineStyle && typeof s.lineStyle.width === 'number') ? s.lineStyle.width : 0
                    });
                }
            }
        }
    }

    function _thinMarkLineLabels(el) {
        if (!el._chart || !el._rawMarkLineData || !el._rawMarkLineData.length) return;
        var chart = el._chart;
        var width = chart.getWidth ? chart.getWidth() : (el.clientWidth || 0);
        if (width <= 0) return;

        var bounds = _resolveGridHorizontalBounds(chart, width);
        var gridLeft = bounds[0];
        var gridRight = bounds[1];

        var items = el._rawMarkLineData;
        var visible = [];
        var shown = new Array(items.length);
        for (var i = 0; i < items.length; i++) {
            shown[i] = false;
            var px = NaN;
            try {
                px = chart.convertToPixel({ xAxisIndex: 0 }, items[i].xAxis);
            } catch (_) {}
            if (typeof px === 'number' && isFinite(px) && px >= gridLeft && px <= gridRight) {
                visible.push({
                    idx: i,
                    px: px,
                    priority: typeof items[i]._priority === 'number' ? items[i]._priority : 1
                });
            }
        }
        // Highest priority wins collisions (Halvings 4 > Events 3 > BIPs 2 > Core 1)
        visible.sort(function(left, right) {
            if (right.priority !== left.priority) return right.priority - left.priority;
            return left.px - right.px;
        });

        var MIN_GAP_PX = 32;
        var placed = [];
        for (var j = 0; j < visible.length; j++) {
            var cand = visible[j];
            var collides = false;
            for (var k = 0; k < placed.length; k++) {
                if (Math.abs(cand.px - placed[k]) < MIN_GAP_PX) {
                    collides = true;
                    break;
                }
            }
            if (!collides) {
                placed.push(cand.px);
                shown[cand.idx] = true;
            }
        }

        var visKey = shown.map(function(b) { return b ? '1' : '0'; }).join('');
        if (visKey === el._lastMarkLineVisKey) return;
        el._lastMarkLineVisKey = visKey;

        var updated = items.map(function(item, idx) {
            var lbl = Object.assign({}, item.label, { show: shown[idx] });
            return Object.assign({}, item, { label: lbl });
        });
        try {
            chart.setOption(
                { series: [{ name: 'Event markers', markLine: { data: updated } }] },
                { notMerge: false, lazyUpdate: true }
            );
        } catch (_) {}
    }

    function _suppressSubpixelStackedAreas(el) {
        if (!el._chart || !el._stackedBaseMeta || el._stackedBaseMeta.length < 2) return;
        var chart = el._chart;
        var selected = {};
        var sPct = 0;
        var ePct = 100;
        try {
            var opt = chart.getOption();
            if (opt && opt.legend && opt.legend[0] && opt.legend[0].selected) {
                selected = opt.legend[0].selected;
            }
            var dz = opt && opt.dataZoom && opt.dataZoom[0];
            if (dz) {
                if (typeof dz.start === 'number' && isFinite(dz.start)) sPct = dz.start;
                if (typeof dz.end === 'number' && isFinite(dz.end)) ePct = dz.end;
            }
        } catch (_) {}

        // Count how many bands in each stack are currently visible
        var visiblePerStack = Object.create(null);
        for (var i = 0; i < el._stackedBaseMeta.length; i++) {
            var m = el._stackedBaseMeta[i];
            if (selected[m.name] !== false) {
                visiblePerStack[m.stack] = (visiblePerStack[m.stack] || 0) + 1;
            }
        }

        var flags = [];
        var patches = [];
        for (var j = 0; j < el._stackedBaseMeta.length; j++) {
            var meta = el._stackedBaseMeta[j];
            var suppress = false;
            if (selected[meta.name] !== false && (visiblePerStack[meta.stack] || 0) > 1) {
                var winMax = _extractSeriesMaxPositive(meta.data, sPct, ePct);
                if (winMax <= 0) {
                    suppress = true;
                } else {
                    try {
                        var y0 = chart.convertToPixel({ yAxisIndex: meta.yAxisIndex }, 0);
                        var yMax = chart.convertToPixel({ yAxisIndex: meta.yAxisIndex }, winMax);
                        if (typeof y0 === 'number' && typeof yMax === 'number' && isFinite(y0) && isFinite(yMax)) {
                            if (Math.abs(y0 - yMax) < 1.0) {
                                suppress = true;
                            }
                        }
                    } catch (_) {}
                }
            }
            flags.push(suppress ? '1' : '0');
            patches.push({
                name: meta.name,
                areaStyle: suppress ? { opacity: 0 } : meta.origAreaStyle,
                lineStyle: { width: suppress ? 0 : meta.origLineWidth }
            });
        }

        var key = flags.join('');
        if (key === el._lastStackSuppressKey) return;
        el._lastStackSuppressKey = key;

        try {
            chart.setOption({ series: patches }, { notMerge: false, lazyUpdate: true });
        } catch (_) {}
    }

    function _scheduleChartVisualPolish(el) {
        if (!el || !el._chart) return;
        if ((!el._rawMarkLineData || !el._rawMarkLineData.length) &&
            (!el._stackedBaseMeta || el._stackedBaseMeta.length < 2)) {
            return;
        }
        if (el._polishRaf) cancelAnimationFrame(el._polishRaf);
        el._polishRaf = requestAnimationFrame(function() {
            el._polishRaf = null;
            if (!el._chart || !el.isConnected) return;
            _thinMarkLineLabels(el);
            _suppressSubpixelStackedAreas(el);
        });
    }

    window.disposeChartElement = function(el) {
        if (!el) return;
        _pendingChartUpdates.delete(el);
        if (el._resizeObs) { el._resizeObs.disconnect(); el._resizeObs = null; }
        if (el._zoomTimer) { clearTimeout(el._zoomTimer); el._zoomTimer = null; }
        if (el._polishRaf) { cancelAnimationFrame(el._polishRaf); el._polishRaf = null; }
        if (el._chart) { el._chart.dispose(); el._chart = null; }
        if (_enterObserver) _enterObserver.unobserve(el);
        if (_exitObserver) _exitObserver.unobserve(el);
        el._lazyObserved = false;
        el._lazyVisible = false;
        el._clickRegistered = false;
        el._lastOptionJson = null;
        el._storedOptionJson = null;
        el._pendingJson = null;
        el._rawMarkLineData = null;
        el._stackedBaseMeta = null;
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

    // Subtle circular `?` tooltip trigger matching Leptos `<MetricTip>` 1:1.
    function makeTipBtn(label, tipText, href, linkLabel) {
        var btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'btc-tip-btn';
        btn.setAttribute('aria-label', 'About ' + label);
        btn.setAttribute('data-tip', tipText);
        if (href) btn.setAttribute('data-tip-href', href);
        if (linkLabel) btn.setAttribute('data-tip-link', linkLabel);
        btn.setAttribute('data-tip-click', '');
        btn.textContent = '?';
        return btn;
    }

    // Block detail modal: uses textContent (XSS-safe) instead of innerHTML
    function bdRow(label, value, cls, tipDef) {
        var row = document.createElement('div');
        row.className = 'bd-row';
        var l = document.createElement('span');
        if (tipDef && tipDef.tip) {
            l.className = 'bd-row-label';
            l.appendChild(document.createTextNode(label));
            l.appendChild(makeTipBtn(label.trim(), tipDef.tip, tipDef.href, tipDef.link));
        } else {
            l.textContent = label;
        }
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
                syncFullscreenOverlays();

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
                        pill.style.cssText = 'padding:2px 8px;border-radius:999px;background:rgba(76,148,196,0.12);border:1px solid rgba(76,148,196,0.38);color:#8dc3e6;font-size:10px;font-family:monospace;';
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
                var exactBlockSize = b.size != null
                    ? (b.size >= 1000
                        ? Number(b.size).toLocaleString() + ' B (' + fmtSize(b.size) + ')'
                        : Number(b.size).toLocaleString() + ' B')
                    : '\u2014';
                body.appendChild(bdRow('Size', exactBlockSize));
                if (b.weight != null) {
                    body.appendChild(bdRow(
                        'Virtual Size',
                        Math.ceil(b.weight / 4).toLocaleString() + ' vB',
                        null,
                        {
                            tip: 'Block weight divided by 4 (rounded up). Every Bitcoin block holds up to 1,000,000 vB (1 vMB).\n\nSegWit & Taproot witness bytes count as 1/4 the virtual size of base bytes.',
                            href: '/faq#blocks-and-weight',
                            link: 'Blocks & weight in FAQ \u2192'
                        }
                    ));
                }
                body.appendChild(bdRow(
                    'Weight',
                    b.weight != null ? Number(b.weight).toLocaleString() + ' WU (' + weightUtil + ')' : '\u2014',
                    null,
                    {
                        tip: 'Consensus block weight out of the 4,000,000 weight-unit (4 MWU) limit. Base bytes count as 4 WU/B; witness bytes count as 1 WU/B.',
                        href: '/faq#blocks-and-weight',
                        link: 'Blocks & weight in FAQ \u2192'
                    }
                ));
                body.appendChild(bdRow('Transactions', b.tx_count != null ? b.tx_count.toLocaleString() : '\u2014'));
                if (b.input_count > 0)
                    body.appendChild(bdRow(
                        'Non-coinbase inputs / outputs',
                        b.input_count.toLocaleString() + ' / ' + (b.output_count || 0).toLocaleString(),
                        null,
                        {
                            tip: 'Inputs spent (existing UTXOs) vs. outputs created (new UTXOs plus OP_RETURN outputs) across user transactions in this block.',
                            href: '/faq#utxo-management',
                            link: 'UTXOs in FAQ \u2192'
                        }
                    ));

                // -- Reward & Fees --
                body.appendChild(bdDivider());
                body.appendChild(bdSection('Reward & Fees'));
                body.appendChild(bdRow(
                    'Block Reward',
                    rewardBtc,
                    null,
                    {
                        tip: 'Maximum reward available to the winning miner: protocol block subsidy plus all transaction fees collected in this block.',
                        href: '/faq#21-million-supply-cap',
                        link: 'Supply & halvings in FAQ \u2192'
                    }
                ));
                body.appendChild(bdRow(
                    '  Subsidy (Era ' + (halvings + 1) + ')',
                    subsidyBtc,
                    null,
                    {
                        tip: 'New bitcoin issued in this block\'s coinbase transaction. Cuts in half every 210,000 blocks (~4 years) toward the 21,000,000 BTC cap.',
                        href: '/faq#21-million-supply-cap',
                        link: 'Halving schedule in FAQ \u2192'
                    }
                ));
                body.appendChild(bdRow('  Fees', feesBtc));
                body.appendChild(bdRow('Median Fee', b.median_fee != null ? b.median_fee.toLocaleString() + ' sats' : '\u2014'));
                var feeRate = (b.weighted_median_fee_rate != null && b.weighted_median_fee_rate > 0)
                    ? b.weighted_median_fee_rate
                    : b.median_fee_rate;
                body.appendChild(bdRow(
                    'Median fee rate',
                    feeRate != null ? feeRate.toFixed(1) + ' sat/vB' : '\u2014',
                    null,
                    {
                        tip: 'Median fee rate paid by transactions in this block (vbyte-weighted when available, in sat/vB).',
                        href: '/faq#what-are-transaction-fees',
                        link: 'Transaction fees in FAQ \u2192'
                    }
                ));
                body.appendChild(bdRow(
                    'Difficulty',
                    b.difficulty != null ? (b.difficulty / 1e12).toFixed(2) + ' T' : '\u2014',
                    null,
                    {
                        tip: 'Mining difficulty for this 2,016-block epoch; finding a valid block takes roughly difficulty \u00d7 2\u00b3\u00b2 double-SHA-256 hashes on average.',
                        href: '/faq#how-does-bitcoin-mining-work',
                        link: 'Mining & difficulty in FAQ \u2192'
                    }
                ));

                // -- Adoption --
                var hasAdoption = (b.segwit_spend_count || 0) > 0 || (b.p2tr_count || 0) > 0;
                if (hasAdoption) {
                    body.appendChild(bdDivider());
                    body.appendChild(bdSection('Adoption'));
                    if (b.segwit_spend_count > 0)
                        body.appendChild(bdRow(
                            'SegWit Txs',
                            b.segwit_spend_count.toLocaleString(),
                            null,
                            {
                                tip: 'Transactions spending at least one SegWit (v0 or Taproot v1) input with discounted witness data.',
                                href: '/faq#blocks-and-weight',
                                link: 'SegWit & weight in FAQ \u2192'
                            }
                        ));
                    if (b.p2tr_count > 0)
                        body.appendChild(bdRow(
                            'Taproot outputs created',
                            b.p2tr_count.toLocaleString(),
                            null,
                            {
                                tip: 'Number of Pay-to-Taproot (P2TR, bc1p...) outputs created in this block.',
                                href: '/faq#bitcoin-address-formats',
                                link: 'Address formats in FAQ \u2192'
                            }
                        ));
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
                        body.appendChild(bdRow(
                            'OP_RETURN',
                            (b.op_return_count).toLocaleString() + ' outputs',
                            null,
                            {
                                tip: 'Provably unspendable data outputs that are never added to the UTXO set (includes Runes, Omni, Counterparty, and text messages).',
                                href: '/observatory/learn/protocols',
                                link: 'Protocol Guide \u2192'
                            }
                        ));
                        if (b.runes_count > 0)
                            body.appendChild(bdRow('  Runes', b.runes_count.toLocaleString() + ' (' + fmtSize(b.runes_bytes || 0) + ')'));
                        if (b.data_carrier_count > 0)
                            body.appendChild(bdRow('  Other OP_RETURN', b.data_carrier_count.toLocaleString() + ' (' + fmtSize(b.data_carrier_bytes || 0) + ')'));
                    }
                    if (b.inscription_count > 0) {
                        var inscBytes = (b.inscription_envelope_bytes && b.inscription_envelope_bytes > 0)
                            ? b.inscription_envelope_bytes
                            : (b.inscription_bytes || 0);
                        body.appendChild(bdRow(
                            'Inscriptions',
                            b.inscription_count.toLocaleString() + ' (' + fmtSize(inscBytes) + ')',
                            null,
                            {
                                tip: 'Ordinals inscriptions embedded inside Taproot witness script envelopes.',
                                href: '/observatory/learn/protocols',
                                link: 'Protocol Guide \u2192'
                            }
                        ));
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
                sigContent.appendChild(bdRow(
                    'BIP-54 coinbase pattern',
                    bip54 ? '\u2713 Matches' : '\u2717 Does not match',
                    null,
                    {
                        tip: 'BIP-54 (Consensus Cleanup) proposes setting the coinbase transaction\'s nLockTime to height - 1 and nSequence != 0xFFFFFFFF to prevent duplicate coinbase TXIDs.',
                        href: '/observatory/horizon',
                        link: 'Open Horizon (Signaling) \u2192'
                    }
                ));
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
                var onHeartbeatPage = window.location.pathname === '/observatory/heartbeat';
                var ekgTitle = document.createElement('span');
                ekgTitle.style.cssText = 'display:inline-flex;align-items:center;gap:5px;';
                ekgTitle.appendChild(document.createTextNode('Heartbeat EKG Anatomy'));
                ekgTitle.appendChild(makeTipBtn(
                    'Heartbeat EKG Anatomy',
                    'How this block\'s real metrics shape its waveform spike on Block Heartbeat: P Wave scales with transaction count, R Peak scales with total fees, and T Wave reflects block weight fullness.',
                    onHeartbeatPage ? null : ('/observatory/heartbeat?block=' + b.height),
                    onHeartbeatPage ? null : 'View block in Heartbeat \u2192'
                ));
                ekgHeader.appendChild(ekgTitle);
                if (!onHeartbeatPage) {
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
                    titleEl.style.color = '#7ed4ab';
                    setTimeout(function() {
                        titleEl.textContent = orig;
                        titleEl.style.color = '';
                    }, 1500);
                };
                modal.classList.remove('hidden');
                syncDetailModalScrollLock();
            })
            .catch(function(e) { console.error('Block detail error:', e); });
    };

    window.closeBlockDetail = function() {
        _blockDetailReqId++;
        var modal = document.getElementById('block-detail-modal');
        if (modal) modal.classList.add('hidden');
        syncDetailModalScrollLock();
        var tip = document.getElementById('btc-tooltip');
        if (tip) tip.classList.remove('visible');
    };

    // Keep portaled Observatory modals and tooltips inside the browser's
    // Fullscreen Top Layer whenever an element (e.g. `#heartbeat-card` or
    // `#single-chart-card`) enters fullscreen, and restore each wrapper cleanly
    // to its original parent on exit. Moving the static outer wrapper leaves
    // Leptos `<Show>` markers inside it untouched.
    //
    // Track moved elements by direct DOM reference rather than re-querying by
    // ID on exit: if an SPA route change unmounts the fullscreen host before
    // `fullscreenchange` fires, the moved overlays become detached from
    // `document` so `getElementById` would return `null` and lose them forever.
    var FULLSCREEN_OVERLAY_IDS = [
        'observatory-detail-portal-root',
        'observatory-pkg-portal-root',
        'observatory-jump-portal-root',
        'heartbeat-landmarks-portal-root',
        'btc-tooltip',
    ];
    var _movedFullscreenOverlays = [];
    function restoreSingleOverlay(el) {
        if (!el) return;
        var origParent = el._fsOrigParent;
        var origNext = el._fsOrigNext;
        el._fsOrigParent = null;
        el._fsOrigNext = null;
        if (origParent && origParent.isConnected && el.parentNode !== origParent) {
            if (origNext && origNext.parentNode === origParent) {
                origParent.insertBefore(el, origNext);
            } else {
                origParent.appendChild(el);
            }
        } else if (document.body && el.parentNode !== document.body && (!origParent || !origParent.isConnected)) {
            document.body.appendChild(el);
        }
    }
    window.restoreFullscreenOverlays = function() {
        if (typeof document === 'undefined' || !document.body) return;
        var list = _movedFullscreenOverlays.slice();
        _movedFullscreenOverlays.length = 0;
        for (var i = 0; i < list.length; i++) {
            restoreSingleOverlay(list[i]);
        }
    };
    function syncFullscreenOverlays() {
        if (typeof document === 'undefined' || !document.body) return;
        var fsEl = document.fullscreenElement || document.webkitFullscreenElement || null;
        if (!fsEl || !fsEl.isConnected || fsEl === document.documentElement || fsEl === document.body) {
            window.restoreFullscreenOverlays();
            return;
        }
        // If fullscreen switched directly from one host to another, restore any
        // tracked overlays that belonged to the previous host first.
        for (var j = _movedFullscreenOverlays.length - 1; j >= 0; j--) {
            var tracked = _movedFullscreenOverlays[j];
            if (tracked.parentNode !== fsEl) {
                _movedFullscreenOverlays.splice(j, 1);
                restoreSingleOverlay(tracked);
            }
        }
        for (var i = 0; i < FULLSCREEN_OVERLAY_IDS.length; i++) {
            var el = document.getElementById(FULLSCREEN_OVERLAY_IDS[i]);
            if (!el) continue;
            if (el.parentNode !== fsEl) {
                if (!el._fsOrigParent) {
                    el._fsOrigParent = el.parentNode;
                    el._fsOrigNext = el.nextSibling;
                }
                fsEl.appendChild(el);
                if (_movedFullscreenOverlays.indexOf(el) === -1) {
                    _movedFullscreenOverlays.push(el);
                }
            }
        }
    }
    if (typeof document !== 'undefined') {
        document.addEventListener('fullscreenchange', syncFullscreenOverlays);
        document.addEventListener('webkitfullscreenchange', syncFullscreenOverlays);
    }

    // Lock background page scroll cleanly (with scrollbar-width compensation)
    // whenever either detail modal is open so scrolling past the bottom of the
    // modal or over the backdrop never scrolls the underlying page.
    var _modalScrollLocked = false;
    function syncDetailModalScrollLock() {
        if (typeof document === 'undefined' || !document.documentElement || !document.body) return;
        var blkModal = document.getElementById('block-detail-modal');
        var txModal = document.getElementById('tx-detail-modal');
        var anyOpen = (blkModal && !blkModal.classList.contains('hidden'))
            || (txModal && !txModal.classList.contains('hidden'));
        if (anyOpen && !_modalScrollLocked) {
            var gutter = Math.max(0, window.innerWidth - document.documentElement.clientWidth);
            document.documentElement.style.overflow = 'hidden';
            document.body.style.overflow = 'hidden';
            if (gutter > 0) document.body.style.paddingRight = gutter + 'px';
            _modalScrollLocked = true;
        } else if (!anyOpen && _modalScrollLocked) {
            document.documentElement.style.overflow = '';
            document.body.style.overflow = '';
            document.body.style.paddingRight = '';
            _modalScrollLocked = false;
        }
    }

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
        var attemptFetch = function(retriesLeft) {
            return fetch('/api/stats/tx/' + txid).then(function(r) {
                if (r.status === 503 && retriesLeft > 0) {
                    return new Promise(function(resolve) {
                        setTimeout(function() { resolve(attemptFetch(retriesLeft - 1)); }, 450);
                    });
                }
                return r.ok ? r.json() : null;
            });
        };
        var p = attemptFetch(1)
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
        if (!txid) return;
        var norm = String(txid).trim().toLowerCase();
        if (norm.length !== 64) return;
        if (getCachedTxDetail(norm) || _txDetailInFlight.has(norm)) return;
        fetchTxDetailCached(norm);
    };

    window.scheduleTxPrefetch = function(txid) {
        if (_txPrefetchTimer) {
            clearTimeout(_txPrefetchTimer);
            _txPrefetchTimer = null;
        }
        if (!txid) return;
        var norm = String(txid).trim().toLowerCase();
        if (norm.length !== 64) return;
        if (getCachedTxDetail(norm) || _txDetailInFlight.has(norm)) return;
        _txPrefetchTimer = setTimeout(function() {
            _txPrefetchTimer = null;
            fetchTxDetailCached(norm);
        }, 100);
    };

    window.cancelTxPrefetch = function() {
        if (_txPrefetchTimer) {
            clearTimeout(_txPrefetchTimer);
            _txPrefetchTimer = null;
        }
    };

    // ── Shared Bitcoin Script opcode glossary (educational inline explainers) ──
    var TX_OPCODE_DOCS = {
        OP_0: 'Pushes an empty byte vector (0). In scriptPubKey, witness version 0 (P2WPKH or P2WSH).',
        OP_1NEGATE: 'Pushes the integer -1 onto the execution stack.',
        OP_RESERVED: 'Reserved opcode; fails execution if reached in legacy/SegWit v0 (OP_SUCCESS80 in Tapscript).',
        OP_1: 'Pushes integer 1. Followed by a 32-byte key in scriptPubKey, signals Taproot (BIP-341).',
        OP_2: 'Pushes integer 2 onto the stack (commonly a 2-of-N multisig threshold).',
        OP_3: 'Pushes integer 3 onto the stack (commonly a 3-key multisig quorum).',
        OP_4: 'Pushes integer 4 onto the stack.',
        OP_5: 'Pushes integer 5 onto the stack.',
        OP_6: 'Pushes integer 6 onto the stack.',
        OP_7: 'Pushes integer 7 onto the stack.',
        OP_8: 'Pushes integer 8 onto the stack.',
        OP_9: 'Pushes integer 9 onto the stack.',
        OP_10: 'Pushes integer 10 onto the stack.',
        OP_11: 'Pushes integer 11 onto the stack.',
        OP_12: 'Pushes integer 12 onto the stack.',
        OP_13: 'Pushes integer 13. Immediately after OP_RETURN, identifies a Runes protocol Runestone.',
        OP_14: 'Pushes integer 14 onto the stack.',
        OP_15: 'Pushes integer 15 onto the stack.',
        OP_16: 'Pushes integer 16 onto the stack.',
        OP_NOP: 'Does nothing; reserved no-op opcode.',
        OP_VER: 'Reserved opcode; fails execution if reached in legacy/SegWit v0 (OP_SUCCESS98 in Tapscript).',
        OP_IF: 'Executes the following branch if the top stack item is non-zero.',
        OP_NOTIF: 'Executes the following branch if the top stack item is zero.',
        OP_VERIF: 'Reserved opcode; makes the transaction invalid even in an unexecuted branch.',
        OP_VERNOTIF: 'Reserved opcode; makes the transaction invalid even in an unexecuted branch.',
        OP_ELSE: 'Starts the alternate branch of an OP_IF / OP_NOTIF conditional.',
        OP_ENDIF: 'Ends an OP_IF / OP_NOTIF block.',
        OP_VERIFY: 'Pops the top stack item and fails the script immediately if it is false (0).',
        OP_RETURN: 'Marks the output provably unspendable so nodes can prune it from the UTXO set.',
        OP_TOALTSTACK: 'Moves the top item from the main stack onto the alternate stack.',
        OP_FROMALTSTACK: 'Moves the top item from the alternate stack back to the main stack.',
        OP_IFDUP: 'Duplicates the top stack item only if it is non-zero.',
        OP_DEPTH: 'Pushes the current number of items on the main execution stack.',
        OP_DUP: 'Duplicates the top item on the execution stack.',
        OP_DROP: 'Removes the top item from the execution stack.',
        OP_2DROP: 'Removes the top two items from the execution stack.',
        OP_2DUP: 'Duplicates the top two items on the execution stack.',
        OP_3DUP: 'Duplicates the top three items on the execution stack.',
        OP_2OVER: 'Copies the third and fourth items from the top of the stack to the top.',
        OP_2ROT: 'Moves the fifth and sixth items from the top of the stack to the top.',
        OP_2SWAP: 'Swaps the top two pairs of items on the execution stack.',
        OP_NIP: 'Removes the second-to-top item from the execution stack.',
        OP_SWAP: 'Swaps the top two items on the execution stack.',
        OP_TUCK: 'Copies the top stack item and inserts it beneath the second-to-top item.',
        OP_OVER: 'Copies the second-from-top stack item onto the top of the stack.',
        OP_PICK: 'Copies the item N positions down in the stack to the top.',
        OP_ROLL: 'Moves the item N positions down in the stack to the top.',
        OP_ROT: 'Rotates the top three items on the stack.',
        OP_CAT: 'Disabled legacy opcode (0x7e): originally concatenated two byte strings; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS126 in Tapscript).',
        OP_SUBSTR: 'Disabled legacy opcode (0x7f): originally returned a substring; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS127 in Tapscript).',
        OP_LEFT: 'Disabled legacy opcode (0x80): originally kept the left N bytes; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS128 in Tapscript).',
        OP_RIGHT: 'Disabled legacy opcode (0x81): originally kept the right N bytes; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS129 in Tapscript).',
        OP_SIZE: 'Pushes the byte length of the top stack item without popping it.',
        OP_INVERT: 'Disabled legacy opcode (0x83): originally flipped all bits; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS131 in Tapscript).',
        OP_AND: 'Disabled legacy opcode (0x84): originally bitwise AND; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS132 in Tapscript).',
        OP_OR: 'Disabled legacy opcode (0x85): originally bitwise OR; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS133 in Tapscript).',
        OP_XOR: 'Disabled legacy opcode (0x86): originally bitwise XOR; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS134 in Tapscript).',
        OP_EQUAL: 'Pushes 1 if the top two stack items are byte-for-byte equal, else 0.',
        OP_EQUALVERIFY: 'Asserts the top two stack items are identical, failing the script if not.',
        OP_RESERVED1: 'Reserved opcode; fails execution if reached in legacy/SegWit v0 (OP_SUCCESS137 in Tapscript).',
        OP_RESERVED2: 'Reserved opcode; fails execution if reached in legacy/SegWit v0 (OP_SUCCESS138 in Tapscript).',
        OP_1ADD: 'Adds 1 to the top stack number.',
        OP_1SUB: 'Subtracts 1 from the top stack number.',
        OP_2MUL: 'Disabled legacy opcode (0x8d): originally multiplied by 2; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS141 in Tapscript).',
        OP_2DIV: 'Disabled legacy opcode (0x8e): originally divided by 2; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS142 in Tapscript).',
        OP_NEGATE: 'Flips the sign of the top stack number.',
        OP_ABS: 'Replaces the top stack number with its absolute (non-negative) value.',
        OP_NOT: 'Logical NOT: turns 0 into 1, and any non-zero value into 0.',
        OP_0NOTEQUAL: 'Pushes 0 if the top value is 0, otherwise pushes 1.',
        OP_ADD: 'Adds the top two stack numbers.',
        OP_SUB: 'Subtracts the top stack number from the second-from-top.',
        OP_MUL: 'Disabled legacy opcode (0x95): originally multiplied two numbers; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS149 in Tapscript).',
        OP_DIV: 'Disabled legacy opcode (0x96): originally divided two numbers; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS150 in Tapscript).',
        OP_MOD: 'Disabled legacy opcode (0x97): originally computed remainder; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS151 in Tapscript).',
        OP_LSHIFT: 'Disabled legacy opcode (0x98): originally shifted bits left; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS152 in Tapscript).',
        OP_RSHIFT: 'Disabled legacy opcode (0x99): originally shifted bits right; invalid in legacy/SegWit v0 even in unexecuted branches (OP_SUCCESS153 in Tapscript).',
        OP_BOOLAND: 'Pushes 1 if both top stack items are non-zero, else 0.',
        OP_BOOLOR: 'Pushes 1 if either of the top two stack items is non-zero, else 0.',
        OP_NUMEQUAL: 'Pushes 1 if the top two stack numbers are numerically equal.',
        OP_NUMEQUALVERIFY: 'Asserts the top two stack numbers are numerically equal.',
        OP_NUMNOTEQUAL: 'Pushes 1 if the top two stack numbers are numerically unequal.',
        OP_LESSTHAN: 'Pushes 1 if the second-from-top number is less than the top number.',
        OP_GREATERTHAN: 'Pushes 1 if the second-from-top number is greater than the top number.',
        OP_LESSTHANOREQUAL: 'Pushes 1 if the second-from-top number is less than or equal to the top number.',
        OP_GREATERTHANOREQUAL: 'Pushes 1 if the second-from-top number is greater than or equal to the top number.',
        OP_MIN: 'Pushes the smaller of the top two stack numbers.',
        OP_MAX: 'Pushes the larger of the top two stack numbers.',
        OP_WITHIN: 'Pushes 1 if x is within the half-open interval [min, max), else 0.',
        OP_RIPEMD160: 'Hashes the top stack item with RIPEMD-160 (20-byte digest).',
        OP_SHA1: 'Hashes the top stack item with SHA-1 (20-byte digest).',
        OP_SHA256: 'Hashes the top stack item with SHA-256 (32-byte digest).',
        OP_HASH160: 'Computes RIPEMD-160(SHA-256(x)), producing a 20-byte hash.',
        OP_HASH256: 'Computes double SHA-256 (SHA-256(SHA-256(x))), producing a 32-byte hash.',
        OP_CODESEPARATOR: 'Separates the signed portion of the script for legacy/Tapscript sighashes.',
        OP_CHECKSIG: 'Verifies a cryptographic signature against a public key and the transaction sighash.',
        OP_CHECKSIGVERIFY: 'Verifies a signature and immediately fails the script if invalid.',
        OP_CHECKMULTISIG: 'Verifies M valid ECDSA signatures against N public keys in order (pops 1 extra dummy item).',
        OP_CHECKMULTISIGVERIFY: 'Verifies M-of-N ECDSA signatures and immediately fails the script if invalid.',
        OP_CHECKSIGADD: 'BIP-342 Tapscript opcode: checks a Schnorr signature and increments an accumulator for M-of-N multisig.',
        OP_NOP1: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).',
        OP_CHECKLOCKTIMEVERIFY: 'BIP-65 absolute timelock: fails if transaction nLockTime is earlier than the required height or timestamp.',
        OP_CHECKSEQUENCEVERIFY: 'BIP-112 relative timelock: fails if the input UTXO has not aged by the required blocks or seconds.',
        OP_NOP4: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).',
        OP_NOP5: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).',
        OP_NOP6: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).',
        OP_NOP7: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).',
        OP_NOP8: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).',
        OP_NOP9: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).',
        OP_NOP10: 'Upgradeable no-op reserved for future soft forks (discouraged by default relay policy).'
    };

    // ── Transaction Anatomy modal renderer ──────────────────
    function renderTxAnatomySurface(container, txid, tx, localData, viewState) {
        container.textContent = '';
        var openKeys = (viewState && viewState.openKeys) ? viewState.openKeys : new Set();
        var shortTxid = txid.length === 64 ? (txid.substring(0, 12) + '\u2026' + txid.slice(-8)) : txid;
        var root = document.createElement('div');
        root.className = 'txa-root';

        var openOtherTx = function(nextTxid) {
            if (!nextTxid || nextTxid.length !== 64) return;
            if (typeof window.showTxDetail === 'function') {
                window.showTxDetail(nextTxid);
            }
        };

        var openBlock = function(heightNum) {
            if (typeof window.closeTxDetail === 'function') window.closeTxDetail();
            if (typeof window.showBlockDetail === 'function') window.showBlockDetail(heightNum);
        };

        var fmtSize = function(bytes) {
            if (bytes == null) return '--';
            if (bytes >= 1000000) return (bytes / 1e6).toFixed(2) + ' MB';
            if (bytes >= 1000) return (bytes / 1e3).toFixed(1) + ' kB';
            return Number(bytes).toLocaleString() + ' B';
        };
        var fmtBtc = function(sats) {
            return sats == null ? '--' : (Number(sats) / 1e8).toFixed(8) + ' BTC';
        };
        var fmtFeeSats = function(sats) {
            if (sats == null) return '--';
            return Number(sats).toLocaleString() + ' sats';
        };
        var fmtRate = function(r) {
            if (r == null || !isFinite(r)) return '--';
            var n = Number(r);
            return (n > 0 && n < 1 ? n.toFixed(2) : n.toFixed(1)) + ' sat/vB';
        };
        var fmtUsd = function(v) {
            if (v == null || !isFinite(v) || v <= 0) return null;
            if (v >= 1e9) return '$' + (v / 1e9).toFixed(2) + 'B';
            if (v >= 1e6) return '$' + (v / 1e6).toFixed(2) + 'M';
            if (v >= 1e3) return '$' + (v / 1e3).toFixed(1) + 'K';
            return '$' + v.toFixed(0);
        };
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
            var sameDay = sameYear && d.getMonth() === now.getMonth() && d.getDate() === now.getDate() && ageSec < 18 * 3600;
            var clock = sameDay ? (hh + ':' + mm + ':' + ss)
                : sameYear ? (months[d.getMonth()] + ' ' + d.getDate() + ', ' + hh + ':' + mm + ':' + ss)
                : (months[d.getMonth()] + ' ' + d.getDate() + ', ' + d.getFullYear() + ', ' + hh + ':' + mm + ':' + ss);
            return clock + ' (' + ageStr + ')';
        };
        var shortAddr = function(s) {
            if (!s) return '';
            return s.length > 26 ? (s.substring(0, 12) + '\u2026' + s.slice(-8)) : s;
        };

        var makeCopyBtn = function(label, valueToCopy, fixedWidth) {
            var btn = document.createElement('button');
            btn.type = 'button';
            btn.className = 'txa-btn' + (fixedWidth ? ' txa-copy-fixed' : '');
            btn.textContent = label;
            btn.addEventListener('click', function(e) {
                e.stopPropagation();
                copyToClipboard(valueToCopy);
                btn.textContent = 'Copied \u2713';
                btn.classList.add('copied');
                setTimeout(function() {
                    btn.textContent = label;
                    btn.classList.remove('copied');
                }, 1400);
            });
            return btn;
        };

        // 1. Header bar: status pill, copyable TXID pill, features, Heartbeat link
        var head = document.createElement('div');
        head.className = 'txa-head';

        var idRow = document.createElement('div');
        idRow.className = 'txa-id-row';

        var bh = tx.block_height != null ? Number(tx.block_height) : (localData && localData.confirmedHeight != null ? Number(localData.confirmedHeight) : null);
        if (tx.replaced) {
            var repPill = document.createElement('span');
            repPill.className = 'txa-pill warn';
            repPill.textContent = 'Replaced via RBF';
            idRow.appendChild(repPill);
        } else if (tx.confirmed) {
            var confEl = document.createElement(bh != null ? 'button' : 'span');
            if (bh != null) {
                confEl.type = 'button';
                confEl.className = 'txa-pill ok clickable';
                confEl.textContent = 'Confirmed #' + bh.toLocaleString();
                confEl.addEventListener('click', function() { openBlock(bh); });
            } else {
                confEl.className = 'txa-pill ok';
                confEl.textContent = 'Confirmed';
            }
            idRow.appendChild(confEl);
        } else {
            var memPill = document.createElement('span');
            memPill.className = 'txa-pill warn';
            memPill.textContent = 'In Mempool';
            idRow.appendChild(memPill);
        }

        var txidPill = document.createElement('span');
        txidPill.className = 'txa-txid-pill';
        var txidSpan = document.createElement('span');
        txidSpan.className = 'txa-txid';
        txidSpan.textContent = shortTxid;
        txidSpan.title = txid;
        txidPill.appendChild(txidSpan);
        txidPill.appendChild(makeCopyBtn('Copy', txid, true));
        idRow.appendChild(txidPill);

        head.appendChild(idRow);

        var actions = document.createElement('div');
        actions.className = 'txa-actions-row';
        if (Array.isArray(tx.features)) {
            for (var fi = 0; fi < tx.features.length; fi++) {
                var fChip = document.createElement('span');
                fChip.className = 'txa-chip';
                fChip.textContent = String(tx.features[fi]);
                actions.appendChild(fChip);
            }
        }
        var shareOrigin = (typeof window !== 'undefined' && window.location && window.location.origin)
            ? window.location.origin
            : 'https://www.wehodlbtc.com';
        var anatomyShareUrl = shareOrigin + '/observatory/tx/' + encodeURIComponent(txid);
        var shareBtn = makeCopyBtn('Copy link', anatomyShareUrl, false);
        shareBtn.title = 'Copy direct link to this Transaction Anatomy';
        actions.appendChild(shareBtn);

        var onHeartbeat = typeof window !== 'undefined' && window.location && window.location.pathname.indexOf('/observatory/heartbeat') === 0;
        if (!onHeartbeat) {
            var hbLink = document.createElement('a');
            hbLink.href = '/observatory/heartbeat?tx=' + encodeURIComponent(txid);
            hbLink.className = 'txa-btn accent';
            hbLink.textContent = 'Heartbeat \u2192';
            hbLink.addEventListener('click', function(e) {
                if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0 && typeof window.closeTxDetail === 'function') {
                    window.closeTxDetail();
                }
            });
            actions.appendChild(hbLink);
        }
        head.appendChild(actions);
        root.appendChild(head);

        var an = tx.anatomy || null;

        // 2. Archive landmarks, Lookout tags/v3 signals, decoded OP_RETURN (preserved)
        var resolvedNotableTags = null;
        var appendBanners = function() {
            if (Array.isArray(tx.landmarks) && tx.landmarks.length > 0) {
                for (var li = 0; li < tx.landmarks.length; li++) {
                    var lm = tx.landmarks[li];
                    var lmColor = lm.color || '#f7931a';
                    var card = document.createElement('div');
                    card.style.cssText = 'padding:10px 12px;border-radius:10px;background:rgba(247,147,26,0.08);border:1px solid ' + lmColor + '55;';
                    var topRow = document.createElement('div');
                    topRow.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:4px;font-family:monospace;font-size:10.5px;';
                    var catBadge = document.createElement('span');
                    catBadge.style.cssText = 'color:' + lmColor + ';font-weight:700;text-transform:uppercase;letter-spacing:0.06em;';
                    catBadge.textContent = '\u2605 ' + (lm.category || 'Landmark');
                    var dateSpan = document.createElement('span');
                    dateSpan.style.cssText = 'color:rgba(241,245,249,0.78);';
                    dateSpan.textContent = lm.date || '';
                    topRow.appendChild(catBadge);
                    topRow.appendChild(dateSpan);
                    card.appendChild(topRow);
                    var lmTitle = document.createElement('div');
                    lmTitle.style.cssText = 'font-weight:600;font-size:13px;color:#ffffff;margin-bottom:4px;';
                    lmTitle.textContent = lm.title || '';
                    card.appendChild(lmTitle);
                    var lmDesc = document.createElement('p');
                    lmDesc.style.cssText = 'margin:0;font-size:12px;line-height:1.5;color:rgba(241,245,249,0.88);';
                    lmDesc.textContent = lm.description || '';
                    card.appendChild(lmDesc);
                    if (window.location.pathname !== '/observatory/archives') {
                        var lmAct = document.createElement('div');
                        lmAct.style.cssText = 'margin-top:7px;font-size:11px;font-family:monospace;';
                        var archA = document.createElement('a');
                        archA.href = lm.slug ? '/observatory/archives?category=all#' + lm.slug : '/observatory/archives';
                        archA.style.cssText = 'color:#f7931a;text-decoration:none;';
                        archA.textContent = 'Read in The Archives \u2192';
                        archA.addEventListener('click', function(e) {
                            if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0 && typeof window.closeTxDetail === 'function') {
                                window.closeTxDetail();
                            }
                        });
                        lmAct.appendChild(archA);
                        card.appendChild(lmAct);
                    }
                    root.appendChild(card);
                }
            }

            var lk = tx.lookout || null;
            var resolvedTags = (localData && Array.isArray(localData.tags) && localData.tags.length > 0) ? localData.tags : null;
            if (!resolvedTags && lk && lk.notable_type) {
                var ntLabelMap = {
                    quantum_safe: { label: 'PQ Script', color: '#3b96c8' },
                    tapscript_vm: { label: 'BitVM / Tapscript', color: '#9b6de0' },
                    dormant_coin: { label: 'Dormant Coin', color: '#e5b83b' },
                    non_standard: { label: 'Non-Standard', color: '#d96363' },
                    whale: { label: 'Whale', color: '#f7931a' },
                    large_inscription: { label: 'Inscription', color: '#f7931a' },
                    consolidation: { label: 'Consolidation', color: '#f7931a' },
                    fan_out: { label: 'Fan-out', color: '#f7931a' },
                    fee_outlier: { label: 'Fee Outlier', color: '#f7931a' },
                    op_return_msg: { label: 'Message', color: '#f7931a' }
                };
                var primaryMeta = ntLabelMap[lk.notable_type] || { label: String(lk.notable_type), color: '#f7931a' };
                resolvedTags = [primaryMeta];
                var lkFlags = lk.flags || 0;
                var secDefs = [
                    [1 << 22, 'quantum_safe'], [1 << 26, 'tapscript_vm'], [1 << 20, 'dormant_coin'], [1 << 21, 'non_standard'],
                    [1 << 1, 'fee_outlier'], [1 << 4, 'large_inscription'], [1 << 6, 'op_return_msg'],
                    [1 << 3, 'fan_out'], [1 << 2, 'consolidation'], [1 << 0, 'whale']
                ];
                for (var si = 0; si < secDefs.length; si++) {
                    if ((lkFlags & secDefs[si][0]) !== 0 && secDefs[si][1] !== lk.notable_type) {
                        var sm = ntLabelMap[secDefs[si][1]];
                        if (sm) resolvedTags.push({ label: sm.label, color: '#cbd5e1' });
                    }
                }
            }
            resolvedNotableTags = resolvedTags;
            // If there is no Anatomy hero card to host notable tags, render them standalone
            if ((!an || !an.summary) && resolvedTags && resolvedTags.length > 0) {
                var tagRow = document.createElement('div');
                tagRow.style.cssText = 'display:flex;flex-wrap:wrap;gap:6px;';
                for (var ti = 0; ti < resolvedTags.length; ti++) {
                    var tg = resolvedTags[ti];
                    if (!tg || !tg.label) continue;
                    var tc = tg.color || '#f7931a';
                    var pill = document.createElement('span');
                    pill.style.cssText = 'padding:2px 8px;border-radius:9999px;font-family:monospace;font-size:11px;font-weight:700;background:' + tc + '22;color:' + tc + ';border:1px solid ' + tc + '55;';
                    pill.textContent = tg.label;
                    tagRow.appendChild(pill);
                }
                root.appendChild(tagRow);
            }

            // Dormant Coin / Non-Standard policy boxes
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
                var addSignalLine = function(parent, label, valNodeOrText, color) {
                    var line = document.createElement('div');
                    line.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;font-family:monospace;font-size:11.5px;';
                    var k = document.createElement('span');
                    k.style.cssText = 'color:rgba(241,245,249,0.78);flex-shrink:0;';
                    k.textContent = label;
                    line.appendChild(k);
                    if (typeof valNodeOrText === 'string') {
                        var v = document.createElement('span');
                        v.style.cssText = 'color:' + (color || '#ffffff') + ';text-align:right;font-weight:600;';
                        v.textContent = valNodeOrText;
                        line.appendChild(v);
                    } else if (valNodeOrText) {
                        line.appendChild(valNodeOrText);
                    }
                    parent.appendChild(line);
                };
                if (resolvedAgeBlocks > 0 || (lMeta && lMeta.dormant_tier)) {
                    var dBox = document.createElement('div');
                    dBox.style.cssText = 'padding:8px 11px;border-radius:9px;background:rgba(224,165,60,0.09);border:1px solid rgba(224,165,60,0.36);display:flex;flex-direction:column;gap:4px;';
                    var tierMap = { satoshi_coinbase: 'Satoshi-era Coinbase', p2pk_spend: 'P2PK Spend', '10y_plus': '10y+ Dormant' };
                    if (resolvedAgeBlocks > 0) {
                        var yrs = resolvedAgeBlocks / 52596;
                        var ageLabel = yrs >= 1 ? (yrs.toFixed(1) + 'y') : (Math.round(resolvedAgeBlocks / 144) + 'd');
                        var tierTxt = (lMeta && lMeta.dormant_tier && tierMap[lMeta.dormant_tier]) ? (' \u00b7 ' + tierMap[lMeta.dormant_tier]) : '';
                        addSignalLine(dBox, 'Dormant Age', ageLabel + ' (' + resolvedAgeBlocks.toLocaleString() + ' blocks)' + tierTxt, '#edc474');
                    }
                    if (lMeta && typeof lMeta.origin_height === 'number') {
                        var origBtn = document.createElement('button');
                        origBtn.type = 'button';
                        origBtn.className = 'txa-prevout-btn';
                        origBtn.textContent = '#' + lMeta.origin_height.toLocaleString();
                        (function(oh) { origBtn.addEventListener('click', function() { openBlock(oh); }); })(lMeta.origin_height);
                        addSignalLine(dBox, 'Origin Block', origBtn);
                    }
                    root.appendChild(dBox);
                }
                var nsList = (lMeta && Array.isArray(lMeta.ns_reasons) && lMeta.ns_reasons.length > 0)
                    ? lMeta.ns_reasons : (resolvedNsReason ? [resolvedNsReason] : []);
                if (nsList.length > 0) {
                    var nsLabels = {
                        taproot_annex: 'Taproot Annex', unknown_tapleaf: 'Unknown Tapleaf', op_success: 'OP_SUCCESS',
                        unknown_witness_v: 'Unknown Witness Ver', nonstandard_script: 'Non-Std Script',
                        bare_multisig_gt3: 'Bare Multisig >3', oversized_weight: '>400k WU', p2wsh_policy: 'P2WSH Policy',
                        invalid_version: 'Unusual Version', undersized_tx: '<65B Stripped', scriptsig_policy: 'ScriptSig Policy',
                        zero_fee_solo: '0-Fee Out-of-Band'
                    };
                    var nsTips = {
                        taproot_annex: 'Taproot Annex (BIP-341): witness carries a final item starting with 0x50. Consensus-valid, but rejected by default Bitcoin Core mempool relay policy (reserved for future soft forks), so it was likely submitted directly to a miner.',
                        unknown_tapleaf: 'Unknown Tapleaf Version: spends a Tapscript leaf with a version byte other than 0xc0. Consensus-valid (reserved for future upgrades), but rejected by default Bitcoin Core relay policy.',
                        op_success: 'OP_SUCCESSx (BIP-342): Tapscript contains an upgrade hook opcode that makes the leaf succeed unconditionally. Consensus-valid, but non-standard under default Bitcoin Core relay policy.',
                        unknown_witness_v: 'Unknown Witness Version: spends an undefined SegWit witness program (v2-v16 or non-standard v1 length). Consensus-valid (anyone-can-spend under current rules), but spending it is rejected by default Bitcoin Core relay policy.',
                        nonstandard_script: 'Non-Standard Script: creates an output scriptPubKey outside Bitcoin Core standard templates (P2PK, P2PKH, P2SH, P2WPKH, P2WSH, P2TR, P2A, future witness versions, OP_RETURN, bare multisig \u22643 keys). Consensus-valid, but not relayed by default nodes.',
                        bare_multisig_gt3: 'Bare Multisig >3 Keys: output uses an unwrapped multisig script with more than 3 public keys, exceeding Bitcoin Core default relay policy.',
                        oversized_weight: 'Oversized Weight: exceeds Bitcoin Core standard transaction weight cap (400,000 WU / 100 kvB for all transactions, plus a 10,000 vB cap for v3 TRUC transactions).',
                        p2wsh_policy: 'P2WSH Policy Limit: witness script or stack exceeds Bitcoin Core P2WSH standardness caps (script > 3,600 B, stack item > 80 B, or > 100 stack items).',
                        invalid_version: 'Unusual nVersion: transaction version is outside Bitcoin Core standard range (v1, v2, or v3 TRUC).',
                        undersized_tx: 'Undersized Transaction (<65 B stripped): non-witness serialized size is under 65 bytes, rejected by default Bitcoin Core relay policy to prevent Merkle-tree leaf/node ambiguity (CVE-2017-12842).',
                        scriptsig_policy: 'ScriptSig Policy: legacy input scriptSig exceeds 1,650 bytes or contains non-push opcodes, violating Bitcoin Core push-only relay policy.',
                        zero_fee_solo: '0-Fee Out-of-Band: confirmed paying 0 sats with no in-block CPFP child sponsor. Typically mined directly by a pool or via an out-of-band accelerator.'
                    };
                    var nsBox = document.createElement('div');
                    nsBox.style.cssText = 'padding:8px 11px;border-radius:9px;background:rgba(217,99,99,0.09);border:1px solid rgba(217,99,99,0.38);';
                    var nsChipWrap = document.createElement('span');
                    nsChipWrap.style.cssText = 'display:inline-flex;flex-wrap:wrap;justify-content:flex-end;gap:5px;';
                    for (var nsi = 0; nsi < nsList.length; nsi++) {
                        var nsCode = String(nsList[nsi]);
                        var nsChip = document.createElement('span');
                        nsChip.textContent = nsLabels[nsCode] || nsCode;
                        nsChip.style.cssText = 'padding:1px 7px;border-radius:6px;background:rgba(217,99,99,0.16);border:1px dashed rgba(217,99,99,0.50);color:#efa1a1;font-weight:600;cursor:help;';
                        nsChip.setAttribute('data-tip', nsTips[nsCode] || 'Violates Bitcoin Core default standardness (relay) policy while remaining consensus-valid.');
                        nsChip.setAttribute('data-tip-href', '/faq#consensus-vs-policy');
                        nsChip.setAttribute('data-tip-link', 'Consensus vs. policy in FAQ \u2192');
                        nsChipWrap.appendChild(nsChip);
                    }
                    addSignalLine(nsBox, 'Policy Violation', nsChipWrap);
                    root.appendChild(nsBox);
                }
            }

            // Decoded OP_RETURN text
            var resolvedOpRet = '';
            var cands = [
                tx.op_return_text ? String(tx.op_return_text) : '',
                localData && localData.opReturnText ? String(localData.opReturnText) : '',
                lk && lk.op_return_text ? String(lk.op_return_text) : ''
            ];
            for (var ci = 0; ci < cands.length; ci++) {
                if (cands[ci].length > resolvedOpRet.length) resolvedOpRet = cands[ci];
            }
            if (resolvedOpRet) {
                var msgBox = document.createElement('div');
                msgBox.style.cssText = 'padding:10px 12px;border-radius:9px;background:rgba(247,147,26,0.08);border:1px solid rgba(247,147,26,0.38);';
                var msgHead = document.createElement('div');
                msgHead.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:6px;';
                var msgLbl = document.createElement('span');
                msgLbl.className = 'txa-eyebrow';
                msgLbl.textContent = 'OP_RETURN Message';
                msgHead.appendChild(msgLbl);
                msgHead.appendChild(makeCopyBtn('Copy', resolvedOpRet));
                msgBox.appendChild(msgHead);
                var msgBody = document.createElement('div');
                msgBody.style.cssText = 'font-family:monospace;font-size:12px;line-height:1.5;color:#ffffff;white-space:pre-wrap;word-break:break-word;max-height:220px;overflow-y:auto;';
                msgBody.textContent = resolvedOpRet;
                msgBox.appendChild(msgBody);
                root.appendChild(msgBox);
            }
        };
        appendBanners();

        // Replaced (evicted) RBF tx fallback
        if (tx.replaced && tx.rbf && tx.rbf.final_txid) {
            var repBox = document.createElement('div');
            repBox.className = 'txa-summary';
            var repEy = document.createElement('div');
            repEy.className = 'txa-eyebrow';
            repEy.textContent = 'Evicted by RBF Replacement';
            var repTxt = document.createElement('div');
            repTxt.className = 'txa-summary-text';
            repTxt.textContent = 'This version was replaced in the mempool via BIP-125 RBF and evicted by Bitcoin Core.';
            var repJump = document.createElement('div');
            repJump.style.cssText = 'margin-top:6px;display:flex;flex-wrap:wrap;gap:8px;align-items:center;';
            var finId = String(tx.rbf.final_txid);
            var jumpBtn = document.createElement('button');
            jumpBtn.type = 'button';
            jumpBtn.className = 'txa-btn accent';
            jumpBtn.textContent = 'Inspect replacement ' + finId.substring(0, 10) + '\u2026' + finId.slice(-6) + ' \u2192';
            jumpBtn.addEventListener('click', function() { openOtherTx(finId); });
            repJump.appendChild(jumpBtn);
            if (tx.rbf.final_status === 'confirmed' && tx.rbf.final_block_height) {
                var fbBtn = document.createElement('button');
                fbBtn.type = 'button';
                fbBtn.className = 'txa-pill ok clickable';
                fbBtn.textContent = 'Confirmed #' + Number(tx.rbf.final_block_height).toLocaleString();
                fbBtn.addEventListener('click', function() { openBlock(Number(tx.rbf.final_block_height)); });
                repJump.appendChild(fbBtn);
            }
            repBox.appendChild(repEy);
            repBox.appendChild(repTxt);
            repBox.appendChild(repJump);
            root.appendChild(repBox);
        }

        // 3. Transaction Anatomy plain-English hero callout (with integrated notable badges)
        if (an && an.summary) {
            var sumBox = document.createElement('div');
            sumBox.className = 'txa-summary';
            var sumTop = document.createElement('div');
            sumTop.className = 'txa-summary-top';
            var ey = document.createElement('div');
            ey.className = 'txa-eyebrow';
            ey.textContent = 'Transaction Anatomy';
            sumTop.appendChild(ey);
            if ((resolvedNotableTags && resolvedNotableTags.length > 0) || tx.script_template) {
                var tagSlot = document.createElement('div');
                tagSlot.style.cssText = 'display:flex;flex-wrap:wrap;gap:5px;align-items:center;';
                if (resolvedNotableTags) {
                    for (var nti = 0; nti < resolvedNotableTags.length; nti++) {
                        var ntg = resolvedNotableTags[nti];
                        if (!ntg || !ntg.label) continue;
                        var ntc = ntg.color || '#f7931a';
                        var npill = document.createElement('span');
                        npill.style.cssText = 'padding:1px 7px;border-radius:9999px;font-family:monospace;font-size:10.5px;font-weight:700;background:' + ntc + '22;color:' + ntc + ';border:1px solid ' + ntc + '55;';
                        npill.textContent = ntg.label;
                        tagSlot.appendChild(npill);
                    }
                }
                if (tx.script_template && tx.script_template.template_hash) {
                    var stpl = tx.script_template;
                    var tplHash = String(stpl.template_hash);
                    var tplShort = '#' + tplHash.substring(0, 8);
                    var tplSeen = Number(stpl.seen_count || 1);
                    var tplColor = tplSeen <= 1 ? '#7ed4ab' : (tplSeen <= 5 ? '#edc474' : '#8dc3e6');
                    var tplLink = document.createElement('a');
                    tplLink.href = '/observatory/lookout?template=' + encodeURIComponent(tplHash);
                    tplLink.style.cssText = 'padding:1px 8px;border-radius:9999px;font-family:monospace;font-size:10.5px;font-weight:700;text-decoration:none;background:' + tplColor + '22;color:' + tplColor + ';border:1px solid ' + tplColor + '66;';
                    var seenSuffix = tplSeen <= 1
                        ? ' \u00b7 1\u00d7 NEW TEMPLATE'
                        : (tplSeen <= 5
                            ? (' \u00b7 ' + tplSeen.toLocaleString() + '\u00d7 RARE')
                            : (' \u00b7 ' + tplSeen.toLocaleString() + '\u00d7'));
                    if (stpl.is_origin && tplSeen > 1) seenSuffix += ' (1st)';
                    tplLink.textContent = 'Template ' + tplShort + seenSuffix;
                    var tplTip = (stpl.family_label || 'Script') + ' (' + (stpl.context_label || 'Script') + '), '
                        + tplSeen.toLocaleString() + ' sighting' + (tplSeen === 1 ? '' : 's')
                        + (stpl.first_seen_height ? (', first seen in block #' + Number(stpl.first_seen_height).toLocaleString()) : '')
                        + '. Click to browse all sightings in The Lookout.';
                    tplLink.title = tplTip;
                    (function(hash) {
                        tplLink.addEventListener('click', function(e) {
                            if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0) {
                                if (typeof window.closeTxDetail === 'function') {
                                    window.closeTxDetail();
                                }
                                if (window.location && window.location.pathname === '/observatory/lookout') {
                                    e.preventDefault();
                                    window.dispatchEvent(new CustomEvent('wehodl-lookout-template', { detail: hash }));
                                }
                            }
                        });
                    })(tplHash);
                    tagSlot.appendChild(tplLink);
                }
                sumTop.appendChild(tagSlot);
            }
            var st = document.createElement('div');
            st.className = 'txa-summary-text';
            st.textContent = an.summary;
            sumBox.appendChild(sumTop);
            sumBox.appendChild(st);
            root.appendChild(sumBox);
        }

        // 4. Unified 2-tier Overview Ledger (4 KPI cells + recessed transfer/timing footer)
        var metaItems = [];
        if (tx.total_input != null && tx.total_input > 0) metaItems.push(['Input', fmtBtc(tx.total_input)]);
        if (tx.total_output != null) {
            var effUsd = localData ? ((localData.effectiveValueUsd > 0) ? localData.effectiveValueUsd : localData.valueUsd) : null;
            var uSuf = fmtUsd(effUsd);
            metaItems.push(['Output', fmtBtc(tx.total_output) + (uSuf ? ' (' + uSuf + ')' : '')]);
        }
        if (tx.confirmed && tx.confirmations) metaItems.push(['Confs', Number(tx.confirmations).toLocaleString()]);
        if (tx.block_time) { var btStr = fmtTimestamp(tx.block_time); if (btStr) metaItems.push(['Block Time', btStr]); }
        var fsTs = (localData && (localData.firstSeen || localData.first_seen)) || tx.first_seen;
        if (fsTs) { var fsStr = fmtTimestamp(fsTs); if (fsStr) metaItems.push(['First Seen', fsStr]); }
        if (tx.version != null) metaItems.push(['Version', tx.version === 3 ? 'v3 (TRUC)' : ('v' + tx.version)]);

        if (!tx.replaced || an) {
            var ledger = document.createElement('div');
            ledger.className = 'txa-ledger';
            var metricsGrid = document.createElement('div');
            metricsGrid.className = 'txa-metrics';
            var addMetric = function(k, v, sub, tipDef) {
                var card = document.createElement('div');
                card.className = 'txa-metric';
                var kEl = document.createElement('div');
                kEl.className = 'txa-metric-k';
                if (tipDef && tipDef.tip) {
                    kEl.style.display = 'inline-flex';
                    kEl.style.alignItems = 'center';
                    kEl.style.gap = '5px';
                    kEl.appendChild(document.createTextNode(k));
                    kEl.appendChild(makeTipBtn(k, tipDef.tip, tipDef.href, tipDef.link));
                } else {
                    kEl.textContent = k;
                }
                var vEl = document.createElement('div');
                vEl.className = 'txa-metric-v';
                vEl.textContent = v;
                var sEl = document.createElement('div');
                sEl.className = 'txa-metric-sub';
                sEl.textContent = sub;
                card.appendChild(kEl);
                card.appendChild(vEl);
                card.appendChild(sEl);
                metricsGrid.appendChild(card);
            };
            var feeVal = tx.fee_known ? tx.fee : (localData && localData.fee != null ? localData.fee : null);
            var rateVal = tx.fee_known ? tx.fee_rate : (localData && localData.feeRate != null ? localData.feeRate : null);
            var vsizeVal = tx.vsize || (an && an.weight_breakdown ? an.weight_breakdown.vsize : null) || (localData && localData.vsize) || null;
            var weightVal = tx.weight || (an && an.weight_breakdown ? an.weight_breakdown.weight : null) || null;
            var rawSizeVal = tx.size || (an && an.weight_breakdown ? an.weight_breakdown.total_bytes : null) || null;

            if (tx.is_coinbase) {
                addMetric('Block Reward', fmtBtc(tx.total_output), 'Subsidy + fees', {
                    tip: 'Actual reward claimed in this block\'s coinbase outputs (up to the protocol block subsidy plus all transaction fees).',
                    href: '/faq#blocks-and-weight',
                    link: 'Blocks & coinbase in FAQ \u2192'
                });
            } else {
                addMetric('Fee Paid', fmtFeeSats(feeVal), rateVal != null ? fmtRate(rateVal) : 'Fee pending', {
                    tip: 'Total miner fee (implicit difference between input value and output value) and fee rate in sat/vB.',
                    href: '/faq#what-are-transaction-fees',
                    link: 'Transaction fees in FAQ \u2192'
                });
            }
            var sizeSubParts = [];
            if (weightVal) sizeSubParts.push(Number(weightVal).toLocaleString() + ' WU');
            if (rawSizeVal) sizeSubParts.push(Number(rawSizeVal).toLocaleString() + ' B raw');
            addMetric(
                'Virtual Size',
                vsizeVal ? Number(vsizeVal).toLocaleString() + ' vB' : '--',
                sizeSubParts.join(' \u00b7 '),
                {
                    tip: 'Consensus weight divided by 4 (rounded up), setting how much of a block\'s 1,000,000 vB limit this transaction uses.',
                    href: '/faq#blocks-and-weight',
                    link: 'Weight & vB in FAQ \u2192'
                }
            );
            addMetric(
                'LockTime',
                an ? an.locktime_label : (tx.locktime ? '#' + Number(tx.locktime).toLocaleString() : '0 (None)'),
                an ? an.locktime_sub : (tx.version != null ? ('v' + tx.version) : ''),
                {
                    tip: 'The transaction cannot be mined until the chain passes this height (< 500,000,000) or Median Time Past timestamp; enforced only when at least one input has nSequence < 0xFFFFFFFF.',
                    href: '/faq#what-are-timelocks',
                    link: 'Timelocks in FAQ \u2192'
                }
            );
            addMetric(
                'Spend Path',
                an ? an.primary_spend_path : (tx.is_coinbase ? 'Coinbase' : 'Standard'),
                an ? an.primary_spend_sub : ((tx.inputs || 0) + ' in \u2192 ' + (tx.outputs || 0) + ' out'),
                {
                    tip: 'Primary spending script type used by this transaction\'s inputs (e.g. Native SegWit, Taproot key-path, Tapscript, or multisig).',
                    href: '/faq#bitcoin-address-formats',
                    link: 'Address & script types in FAQ \u2192'
                }
            );
            ledger.appendChild(metricsGrid);

            if (metaItems.length > 0) {
                var metaStrip = document.createElement('div');
                metaStrip.className = 'txa-meta-strip';
                for (var mi = 0; mi < metaItems.length; mi++) {
                    var kv = document.createElement('span');
                    kv.className = 'txa-meta-kv';
                    var ks = document.createElement('span');
                    ks.textContent = metaItems[mi][0];
                    var vs = document.createElement('strong');
                    vs.textContent = metaItems[mi][1];
                    kv.appendChild(ks);
                    kv.appendChild(vs);
                    metaStrip.appendChild(kv);
                }
                ledger.appendChild(metaStrip);
            }
            root.appendChild(ledger);
        }

        // 5. Base vs Witness Breakdown bar
        if (an && an.weight_breakdown && an.weight_breakdown.total_bytes > 0) {
            var wData = an.weight_breakdown;
            var basePct = Math.max(4, Math.min(100, Math.round((wData.base_bytes / wData.total_bytes) * 100)));
            var witPct = wData.witness_bytes > 0 ? Math.max(0, 100 - basePct) : 0;
            var wWrap = document.createElement('div');
            wWrap.className = 'txa-weight';
            var wTop = document.createElement('div');
            wTop.className = 'txa-weight-top';
            var wTitle = document.createElement('span');
            wTitle.style.cssText = 'display:inline-flex;align-items:center;gap:5px;';
            wTitle.appendChild(document.createTextNode('Base vs Witness Breakdown'));
            wTitle.appendChild(makeTipBtn(
                'Base vs Witness Breakdown',
                'Under SegWit and Taproot, base transaction fields count as 4 weight units per byte while signature/script witness data counts as 1 WU/byte (a 75% weight discount).',
                '/faq#blocks-and-weight',
                'SegWit & weight in FAQ \u2192'
            ));
            wTop.appendChild(wTitle);
            if (wData.saved_vb > 0) {
                var wSave = document.createElement('strong');
                var pctTxt = wData.saved_pct > 0 ? (wData.saved_pct + '%') : '<1%';
                var satTxt = (wData.saved_sats != null && wData.saved_sats > 0) ? (' \u00b7 ~' + Number(wData.saved_sats).toLocaleString() + ' sats') : '';
                wSave.textContent = 'SegWit saved ' + Number(wData.saved_vb).toLocaleString() + ' vB (' + pctTxt + satTxt + ')';
                wTop.appendChild(wSave);
            } else {
                var wNoSave = document.createElement('span');
                wNoSave.style.cssText = 'color:#edc474;font-family:monospace;font-weight:600;';
                wNoSave.textContent = 'No SegWit witness discount (0% saved)';
                wTop.appendChild(wNoSave);
            }
            wWrap.appendChild(wTop);

            var track = document.createElement('div');
            track.className = 'txa-bar-track';
            var bBar = document.createElement('div');
            bBar.className = 'txa-bar-base';
            bBar.style.width = basePct + '%';
            track.appendChild(bBar);
            if (witPct > 0) {
                var witBar = document.createElement('div');
                witBar.className = 'txa-bar-wit';
                witBar.style.width = witPct + '%';
                track.appendChild(witBar);
            }
            wWrap.appendChild(track);

            var wLeg = document.createElement('div');
            wLeg.className = 'txa-weight-legend';
            var makeLegItem = function(dotColor, txt) {
                var s = document.createElement('span');
                var d = document.createElement('span');
                d.className = 'txa-dot';
                d.style.background = dotColor;
                s.appendChild(d);
                s.appendChild(document.createTextNode(txt));
                return s;
            };
            wLeg.appendChild(makeLegItem('#f7931a', 'Base ' + Number(wData.base_bytes).toLocaleString() + ' B (4 WU/B)'));
            wLeg.appendChild(makeLegItem('#3b96c8', 'Witness ' + Number(wData.witness_bytes).toLocaleString() + ' B (1 WU/B)'));
            wWrap.appendChild(wLeg);
            root.appendChild(wWrap);
        }

        // 6. RBF Replacement Timeline (clickable version hops)
        if (tx.rbf && Array.isArray(tx.rbf.timeline) && tx.rbf.timeline.length > 1) {
            var rbf = tx.rbf;
            var rbfSec = document.createElement('div');
            rbfSec.className = 'txa-sec-row';
            var rbfT = document.createElement('span');
            rbfT.className = 'txa-sec-title';
            rbfT.style.cssText = 'display:inline-flex;align-items:center;gap:5px;';
            rbfT.appendChild(document.createTextNode('RBF Replacement Timeline (' + rbf.timeline.length + ' versions)'));
            rbfT.appendChild(makeTipBtn(
                'RBF Replacement Timeline',
                'Sequence of Replace-By-Fee versions broadcast while unconfirmed, each spending the same input(s) with a higher fee rate to speed up confirmation.',
                '/faq#stuck-transaction-rbf-cpfp',
                'RBF & CPFP in FAQ \u2192'
            ));
            rbfSec.appendChild(rbfT);
            root.appendChild(rbfSec);

            var rbfList = document.createElement('div');
            rbfList.style.cssText = 'display:flex;flex-direction:column;gap:5px;';
            for (var hi = 0; hi < rbf.timeline.length; hi++) {
                var hop = rbf.timeline[hi];
                var hopId = String(hop.txid || '');
                var isCur = hopId.toLowerCase() === txid.toLowerCase();
                var isLast = hi === rbf.timeline.length - 1;
                var hRate = (hop.fee != null && hop.vsize > 0) ? (hop.fee / hop.vsize) : null;
                var hStatus = !isLast ? 'Replaced'
                    : (rbf.final_status === 'confirmed'
                        ? (rbf.final_block_height ? ('#' + Number(rbf.final_block_height).toLocaleString()) : 'Confirmed')
                        : (rbf.final_status === 'unconfirmed' ? 'Active' : 'Latest'));
                var hopBtn = document.createElement('button');
                hopBtn.type = 'button';
                hopBtn.style.cssText = isCur
                    ? 'display:flex;align-items:center;justify-content:space-between;gap:8px;width:100%;padding:6px 10px;border-radius:7px;background:rgba(247,147,26,0.16);border:1px solid rgba(247,147,26,0.5);color:#ffffff;font-family:monospace;font-size:11.5px;text-align:left;cursor:default;'
                    : 'display:flex;align-items:center;justify-content:space-between;gap:8px;width:100%;padding:6px 10px;border-radius:7px;background:#122b46;border:1px solid rgba(255,255,255,0.14);color:rgba(241,245,249,0.9);font-family:monospace;font-size:11.5px;text-align:left;cursor:pointer;';
                var lSp = document.createElement('span');
                lSp.textContent = 'v' + (hi + 1) + ' \u00b7 ' + hopId.substring(0, 10) + '\u2026' + hopId.slice(-6);
                var rSp = document.createElement('span');
                rSp.style.color = !isLast ? 'rgba(241,245,249,0.72)' : ((rbf.final_status === 'confirmed' || rbf.final_status === 'unconfirmed') ? '#7ed4ab' : '#f7931a');
                rSp.textContent = fmtRate(hRate) + ' \u00b7 ' + hStatus;
                hopBtn.appendChild(lSp);
                hopBtn.appendChild(rSp);
                if (!isCur) {
                    (function(targetId) { hopBtn.addEventListener('click', function() { openOtherTx(targetId); }); })(hopId);
                }
                rbfList.appendChild(hopBtn);
            }
            root.appendChild(rbfList);
        }

        // 7. Mempool Package & Lineage (unconfirmed parent/child chains)
        if (tx.lineage) {
            var lin = tx.lineage;
            var pkgVsize = Math.max(lin.ancestor_vsize || 0, lin.descendant_vsize || 0);
            var linBox = document.createElement('div');
            linBox.className = 'txa-weight';
            var linHead = document.createElement('div');
            linHead.className = 'txa-sec-row';
            var linTitle = document.createElement('span');
            linTitle.className = 'txa-sec-title';
            linTitle.style.cssText = 'display:inline-flex;align-items:center;gap:5px;';
            linTitle.appendChild(document.createTextNode('Mempool Package & Lineage'));
            linTitle.appendChild(makeTipBtn(
                'Mempool Package and Lineage',
                'Unconfirmed parent/child chain connected to this transaction. Miners evaluate unconfirmed ancestors and CPFP child boosts together by their combined effective fee rate.',
                '/faq#package-relay-truc-p2a',
                'Packages, TRUC & P2A in FAQ \u2192'
            ));
            var linMeta = document.createElement('span');
            linMeta.className = 'txa-chip';
            linMeta.textContent = (lin.ancestor_count || 1) + ' anc \u00b7 ' + (lin.descendant_count || 1) + ' desc \u00b7 ' + Number(pkgVsize).toLocaleString() + ' vB';
            var linRight = document.createElement('span');
            linRight.style.cssText = 'display:inline-flex;align-items:center;gap:6px;flex-wrap:wrap;';
            linRight.appendChild(linMeta);
            if (tx.txid) {
                var treeLink = document.createElement('a');
                treeLink.href = '/observatory/heartbeat?tx=' + encodeURIComponent(tx.txid) + '&tree=1';
                treeLink.className = 'txa-btn accent';
                treeLink.style.cssText = 'text-decoration:none;font-weight:600;padding:2px 9px;';
                treeLink.title = 'Open interactive Mempool Package DAG & researcher export';
                treeLink.textContent = 'Inspect Tree \u2192';
                (function(targetTxid, linSnapshot) {
                    treeLink.addEventListener('click', function(e) {
                        if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey || e.button !== 0) return;
                        if (typeof window.__obsOpenPackageTree === 'function' && linSnapshot) {
                            e.preventDefault();
                            if (typeof window.closeTxDetail === 'function') window.closeTxDetail();
                            try {
                                window.__obsOpenPackageTree(targetTxid, JSON.stringify(linSnapshot));
                            } catch (_) {
                                window.location.href = treeLink.href;
                            }
                        } else if (typeof window.closeTxDetail === 'function') {
                            window.closeTxDetail();
                        }
                    });
                })(String(tx.txid), lin);
                linRight.appendChild(treeLink);
            }
            linHead.appendChild(linTitle);
            linHead.appendChild(linRight);
            linBox.appendChild(linHead);
            if (lin.effective_fee_rate != null) {
                var effRow = document.createElement('div');
                effRow.style.cssText = 'font-family:monospace;font-size:11.5px;color:rgba(241,245,249,0.88);';
                var tagNote = lin.cpfp_boosted ? ' (CPFP boosted)' : (lin.paying_for_parent ? ' (paying for parent)' : '');
                effRow.textContent = 'Effective Mining Rate: ' + fmtRate(lin.effective_fee_rate) + tagNote;
                linBox.appendChild(effRow);
            }
            var appendRelRow = function(lblTxt, list, cls, arrow) {
                if (!Array.isArray(list) || list.length === 0) return;
                var rw = document.createElement('div');
                rw.style.cssText = 'display:flex;flex-wrap:wrap;gap:5px;align-items:center;';
                var l = document.createElement('span');
                l.style.cssText = 'font-family:monospace;font-size:10.5px;color:rgba(241,245,249,0.78);margin-right:4px;';
                l.textContent = lblTxt + ':';
                rw.appendChild(l);
                for (var ri = 0; ri < list.length; ri++) {
                    var relId = String(list[ri]);
                    var relBtn = document.createElement('button');
                    relBtn.type = 'button';
                    relBtn.className = 'txa-btn ' + cls;
                    relBtn.textContent = arrow + ' ' + relId.substring(0, 8) + '\u2026' + relId.slice(-6);
                    (function(nid) { relBtn.addEventListener('click', function() { openOtherTx(nid); }); })(relId);
                    rw.appendChild(relBtn);
                }
                linBox.appendChild(rw);
            };
            appendRelRow('Parents', lin.parents, 'info', '\u2191');
            appendRelRow('Children', lin.children, 'accent', '\u2193');
            root.appendChild(linBox);
        }

        // Helper: render interactive disassembled ASM block with clickable opcodes,
        // clickable data pushes (full hex + copy), and on-demand opcode paging.
        var buildAsmSection = function(parentEl, asmTokens, scriptMeta) {
            if (!Array.isArray(asmTokens) || asmTokens.length === 0) return;

            var totalOps = (scriptMeta && scriptMeta.totalOps > 0) ? scriptMeta.totalOps : asmTokens.length;
            var scriptBytes = (scriptMeta && scriptMeta.scriptBytes > 0) ? scriptMeta.scriptBytes : 0;
            var foldedAsm = (scriptMeta && Array.isArray(scriptMeta.foldedAsm) && scriptMeta.foldedAsm.length > 0)
                ? scriptMeta.foldedAsm
                : null;
            var isFoldedView = !!foldedAsm;
            var foldToggleBtn = null;
            var formatToggleBtn = null;
            var moreOpsBtn = null;
            var hasStatementOps = function(toks) {
                if (!Array.isArray(toks) || toks.length < 4) return false;
                for (var si = 0; si < toks.length; si++) {
                    var op = toks[si] && toks[si].op;
                    if (!op) continue;
                    if (op === 'OP_IF' || op === 'OP_NOTIF' || op === 'OP_ELSE' || op === 'OP_ENDIF'
                        || op === 'OP_CODESEPARATOR'
                        || (op.length >= 6 && op.slice(-6) === 'VERIFY')) {
                        return true;
                    }
                }
                return false;
            };
            var isStatementView = hasStatementOps(isFoldedView ? foldedAsm : asmTokens);
            var hasRealScriptHeader = scriptMeta && (scriptMeta.scriptLabel || scriptMeta.side === 'out') && scriptBytes > 0;
            if (hasRealScriptHeader) {
                var scLabel = document.createElement('div');
                scLabel.className = 'txa-sub-label';
                var scLeft = document.createElement('span');
                scLeft.textContent = scriptMeta.side === 'out'
                    ? 'Locking Script (scriptPubKey)'
                    : ('Executed Script \u00b7 ' + scriptMeta.scriptLabel);
                var scRight = document.createElement('span');
                scRight.style.cssText = 'display:inline-flex;align-items:center;gap:8px;flex-wrap:wrap;';
                var scStats = document.createElement('span');
                scStats.textContent = Number(scriptBytes).toLocaleString() + ' B \u00b7 ' + Number(totalOps).toLocaleString() + ' ops';
                scRight.appendChild(scStats);
                if (hasStatementOps(asmTokens) || (foldedAsm && hasStatementOps(foldedAsm))) {
                    formatToggleBtn = document.createElement('button');
                    formatToggleBtn.type = 'button';
                    formatToggleBtn.style.cssText = 'padding:1px 7px;border-radius:9999px;font-family:monospace;font-size:10.5px;font-weight:600;background:rgba(255,255,255,0.06);color:#cbd5e1;border:1px solid rgba(255,255,255,0.18);cursor:pointer;';
                    formatToggleBtn.title = 'Toggle between indented statement lines and compact inline script view';
                    scRight.appendChild(formatToggleBtn);
                }
                if (foldedAsm) {
                    foldToggleBtn = document.createElement('button');
                    foldToggleBtn.type = 'button';
                    foldToggleBtn.style.cssText = 'padding:1px 8px;border-radius:9999px;font-family:monospace;font-size:10.5px;font-weight:600;background:rgba(76,148,196,0.14);color:#8dc3e6;border:1px solid rgba(76,148,196,0.42);cursor:pointer;';
                    foldToggleBtn.title = 'Toggle between folded run-length script view and raw opcode view';
                    scRight.appendChild(foldToggleBtn);
                }
                scLabel.appendChild(scLeft);
                scLabel.appendChild(scRight);
                parentEl.appendChild(scLabel);
            }
            if (scriptMeta && scriptMeta.scriptExplain) {
                var scExp = document.createElement('div');
                scExp.className = 'txa-script-explain';
                scExp.textContent = scriptMeta.scriptExplain;
                parentEl.appendChild(scExp);
            }

            // 1-line Script Summary Bar (prefers exact whole-script Rust summary over preview tokens)
            var summaryBar = document.createElement('div');
            summaryBar.className = 'txa-asm-summary';
            summaryBar.style.display = 'none';
            var updateSummaryBar = function(tokens) {
                if (!hasRealScriptHeader) {
                    summaryBar.style.display = 'none';
                    return;
                }
                var srv = scriptMeta && scriptMeta.scriptSummary ? scriptMeta.scriptSummary : null;
                var sigs = 0, hashes = 0, branches = 0, cltv = false, csv = false, special = 0;
                var isPreviewOnly = false;
                if (srv) {
                    sigs = srv.sig_ops || 0;
                    hashes = srv.hash_ops || 0;
                    branches = srv.branches || 0;
                    cltv = !!srv.cltv;
                    csv = !!srv.csv;
                    special = srv.special_ops || 0;
                } else {
                    if (!Array.isArray(tokens) || tokens.length < 3) {
                        summaryBar.style.display = 'none';
                        return;
                    }
                    isPreviewOnly = totalOps > tokens.length;
                    for (var bi = 0; bi < tokens.length; bi++) {
                        var bt = tokens[bi];
                        if (!bt) continue;
                        if (bt.kind === 'op-sig') sigs++;
                        else if (bt.kind === 'op-hash') hashes++;
                        else if (bt.kind === 'op-trunc' && bt.op) special++;
                        if (bt.op === 'OP_IF' || bt.op === 'OP_NOTIF') branches++;
                        else if (bt.op === 'OP_CHECKLOCKTIMEVERIFY') cltv = true;
                        else if (bt.op === 'OP_CHECKSEQUENCEVERIFY') csv = true;
                    }
                }
                var items = [];
                if (sigs > 0) items.push(sigs.toLocaleString() + (sigs === 1 ? ' sig check' : ' sig checks'));
                if (hashes > 0) items.push(hashes.toLocaleString() + (hashes === 1 ? ' hash' : ' hashes'));
                if (branches > 0) items.push(branches.toLocaleString() + (branches === 1 ? ' branch' : ' branches'));
                if (cltv) items.push('CLTV');
                if (csv) items.push('CSV');
                if (special > 0) items.push(special.toLocaleString() + (special === 1 ? ' disabled/OP_SUCCESS' : ' disabled/OP_SUCCESS ops'));
                if (items.length === 0) {
                    summaryBar.style.display = 'none';
                    return;
                }
                summaryBar.textContent = '';
                summaryBar.style.display = 'flex';
                if (isPreviewOnly) {
                    var pre = document.createElement('span');
                    pre.style.color = 'rgba(255,255,255,0.5)';
                    pre.textContent = 'Preview: ';
                    summaryBar.appendChild(pre);
                }
                for (var ii = 0; ii < items.length; ii++) {
                    if (ii > 0) {
                        var dot = document.createElement('span');
                        dot.className = 'sep';
                        dot.textContent = '\u00b7';
                        summaryBar.appendChild(dot);
                    }
                    var seg = document.createElement('span');
                    seg.textContent = items[ii];
                    summaryBar.appendChild(seg);
                }
            };
            parentEl.appendChild(summaryBar);

            var asmBox = document.createElement('div');
            asmBox.className = 'txa-asm';
            var noteSlot = document.createElement('div');
            var activeTokEl = null;
            var hasInteractiveTok = false;
            var rawTokensCache = asmTokens.slice();
            var loadedOps = asmTokens.length;

            var kindClass = {
                'op': 'txa-tok-op',
                'op-hash': 'txa-tok-hash',
                'op-sig': 'txa-tok-sig',
                'op-push': 'txa-tok-push',
                'op-trunc': 'txa-tok-trunc'
            };

            var showTokenNote = function(el, buildBodyFn) {
                if (activeTokEl === el) {
                    el.classList.remove('active');
                    activeTokEl = null;
                    noteSlot.textContent = '';
                    return;
                }
                if (activeTokEl) activeTokEl.classList.remove('active');
                el.classList.add('active');
                activeTokEl = el;
                noteSlot.textContent = '';
                var note = document.createElement('div');
                note.className = 'txa-asm-note';
                buildBodyFn(note);
                noteSlot.appendChild(note);
            };

            var buildTokenSpan = function(tok) {
                var sp = document.createElement('span');
                var cls = kindClass[tok.kind] || 'txa-tok-push';
                var opDoc = null;
                if (tok.op) {
                    if (TX_OPCODE_DOCS[tok.op]) {
                        opDoc = TX_OPCODE_DOCS[tok.op];
                    } else if (tok.op.indexOf('OP_SUCCESS') === 0) {
                        opDoc = 'BIP-342 Tapscript soft-fork hook: makes the entire leaf succeed unconditionally (non-standard under default relay policy).';
                    }
                }
                if (opDoc) {
                    hasInteractiveTok = true;
                    sp.className = cls + ' txa-op-btn';
                    sp.title = 'Click to explain ' + tok.op;
                    (function(el, opName, docStr) {
                        el.addEventListener('click', function() {
                            showTokenNote(el, function(note) {
                                var c = document.createElement('code');
                                c.textContent = opName;
                                note.appendChild(c);
                                note.appendChild(document.createTextNode(docStr));
                            });
                        });
                    })(sp, tok.op, opDoc);
                } else if (tok.push_explain) {
                    hasInteractiveTok = true;
                    sp.className = cls + ' txa-push-btn';
                    sp.title = (tok.push_bytes != null) ? 'Click to inspect data push' : 'Click to inspect folded pattern';
                    (function(el, pushBytes, pushExplain, pushHex) {
                        el.addEventListener('click', function() {
                            showTokenNote(el, function(note) {
                                var c = document.createElement('code');
                                c.textContent = (pushBytes != null)
                                    ? ('DATA PUSH (' + Number(pushBytes).toLocaleString() + ' B)')
                                    : 'FOLDED PATTERN';
                                note.appendChild(c);
                                note.appendChild(document.createTextNode(pushExplain));
                                if (pushHex && pushHex.length > 0) {
                                    var hexRow = document.createElement('div');
                                    hexRow.className = 'txa-asm-note-hex';
                                    var hexVal = document.createElement('span');
                                    hexVal.textContent = pushHex;
                                    hexRow.appendChild(hexVal);
                                    if (pushHex.indexOf('...') === -1) {
                                        hexRow.appendChild(makeCopyBtn('Copy', pushHex, true));
                                    }
                                    note.appendChild(hexRow);
                                }
                            });
                        });
                    })(sp, tok.push_bytes, tok.push_explain, tok.push_hex || '');
                } else {
                    sp.className = cls;
                }
                sp.textContent = tok.text;
                return sp;
            };

            var appendTokens = function(tokens, prependSpace) {
                if (isStatementView && hasStatementOps(tokens)) {
                    var indent = 0;
                    var curLine = null;
                    var flushLine = function() {
                        if (curLine && curLine.childNodes.length > 0) {
                            asmBox.appendChild(curLine);
                        }
                        curLine = null;
                    };
                    var ensureLine = function(level) {
                        if (!curLine) {
                            curLine = document.createElement('span');
                            curLine.className = 'txa-asm-line';
                            if (level > 0) {
                                curLine.style.paddingLeft = (Math.min(level, 6) * 16) + 'px';
                            }
                        }
                        return curLine;
                    };
                    for (var ai = 0; ai < tokens.length; ai++) {
                        var tok = tokens[ai];
                        var op = tok && tok.op ? tok.op : '';
                        if (op === 'OP_IF' || op === 'OP_NOTIF') {
                            flushLine();
                            var ifLine = ensureLine(indent);
                            ifLine.appendChild(buildTokenSpan(tok));
                            flushLine();
                            indent++;
                            continue;
                        }
                        if (op === 'OP_ELSE') {
                            flushLine();
                            indent = Math.max(0, indent - 1);
                            var elseLine = ensureLine(indent);
                            elseLine.appendChild(buildTokenSpan(tok));
                            flushLine();
                            indent++;
                            continue;
                        }
                        if (op === 'OP_ENDIF') {
                            flushLine();
                            indent = Math.max(0, indent - 1);
                            var endLine = ensureLine(indent);
                            endLine.appendChild(buildTokenSpan(tok));
                            flushLine();
                            continue;
                        }
                        var ln = ensureLine(indent);
                        if (ln.childNodes.length > 0) ln.appendChild(document.createTextNode(' '));
                        ln.appendChild(buildTokenSpan(tok));
                        if (op === 'OP_CODESEPARATOR' || (op.length >= 6 && op.slice(-6) === 'VERIFY')) {
                            flushLine();
                        }
                    }
                    flushLine();
                    return;
                }
                for (var bi = 0; bi < tokens.length; bi++) {
                    if (prependSpace || bi > 0) asmBox.appendChild(document.createTextNode(' '));
                    asmBox.appendChild(buildTokenSpan(tokens[bi]));
                }
            };

            var renderAsmView = function() {
                asmBox.textContent = '';
                activeTokEl = null;
                noteSlot.textContent = '';
                var activeTokens = (isFoldedView && foldedAsm) ? foldedAsm : rawTokensCache;
                updateSummaryBar(rawTokensCache);
                appendTokens(activeTokens, false);
                if (formatToggleBtn) {
                    var canFmt = hasStatementOps(activeTokens);
                    formatToggleBtn.style.display = canFmt ? '' : 'none';
                    formatToggleBtn.textContent = isStatementView ? 'Statements' : 'Inline';
                }
                if (foldToggleBtn && foldedAsm) {
                    var foldedCount = 0;
                    for (var fi = 0; fi < foldedAsm.length; fi++) {
                        if (foldedAsm[fi].kind !== 'op-trunc') foldedCount++;
                    }
                    foldToggleBtn.textContent = isFoldedView
                        ? ('Folded (' + foldedCount + ') \u00b7 Show Raw')
                        : ('Raw (' + Number(totalOps).toLocaleString() + ') \u00b7 Fold');
                }
                if (moreOpsBtn) {
                    moreOpsBtn.style.display = (isFoldedView || totalOps <= loadedOps) ? 'none' : '';
                }
            };

            if (formatToggleBtn) {
                formatToggleBtn.addEventListener('click', function() {
                    isStatementView = !isStatementView;
                    renderAsmView();
                });
            }

            if (foldToggleBtn) {
                foldToggleBtn.addEventListener('click', function() {
                    isFoldedView = !isFoldedView;
                    renderAsmView();
                });
            }

            renderAsmView();
            parentEl.appendChild(asmBox);

            // On-demand opcode paging button when script exceeds initial 128-op preview
            if (scriptMeta && totalOps > loadedOps) {
                moreOpsBtn = document.createElement('button');
                moreOpsBtn.type = 'button';
                moreOpsBtn.className = 'txa-fold-btn';
                var loadingOps = false;
                var syncMoreOpsLabel = function() {
                    var rem = Math.max(0, totalOps - loadedOps);
                    if (rem <= 0) {
                        if (moreOpsBtn.parentNode) moreOpsBtn.parentNode.removeChild(moreOpsBtn);
                        return;
                    }
                    var step = Math.min(256, rem);
                    moreOpsBtn.textContent = rem <= 256
                        ? ('Show all ' + rem.toLocaleString() + ' remaining opcodes \u25be')
                        : ('Show next ' + step + ' opcodes (' + rem.toLocaleString() + ' remaining) \u25be');
                    moreOpsBtn.style.display = isFoldedView ? 'none' : '';
                };
                syncMoreOpsLabel();
                moreOpsBtn.addEventListener('click', function() {
                    if (loadingOps) return;
                    loadingOps = true;
                    moreOpsBtn.textContent = 'Loading opcodes from node\u2026';
                    var url = '/api/stats/tx/' + encodeURIComponent(txid)
                        + '/script?side=' + encodeURIComponent(scriptMeta.side)
                        + '&index=' + encodeURIComponent(scriptMeta.index)
                        + '&offset=' + encodeURIComponent(loadedOps)
                        + '&limit=256';
                    fetch(url)
                        .then(function(r) { return r.ok ? r.json() : null; })
                        .then(function(pageData) {
                            loadingOps = false;
                            if (!pageData || !Array.isArray(pageData.tokens) || pageData.tokens.length === 0) {
                                syncMoreOpsLabel();
                                return;
                            }
                            for (var ti = 0; ti < pageData.tokens.length; ti++) {
                                rawTokensCache.push(pageData.tokens[ti]);
                            }
                            var hadPrev = loadedOps > 0;
                            loadedOps += pageData.tokens.length;
                            if (typeof pageData.total_ops === 'number' && pageData.total_ops > totalOps) {
                                totalOps = pageData.total_ops;
                            }
                            if (pageData.remaining <= 0) {
                                loadedOps = totalOps;
                            }
                            if (!isFoldedView) {
                                if (isStatementView && hasStatementOps(rawTokensCache)) {
                                    renderAsmView();
                                } else {
                                    updateSummaryBar(rawTokensCache);
                                    appendTokens(pageData.tokens, hadPrev);
                                }
                            }
                            syncMoreOpsLabel();
                        })
                        .catch(function() {
                            loadingOps = false;
                            syncMoreOpsLabel();
                        });
                });
                parentEl.appendChild(moreOpsBtn);
            }

            if (hasInteractiveTok) {
                var hint = document.createElement('div');
                hint.className = 'txa-hint';
                hint.textContent = 'Click any opcode or data push above to inspect it.';
                noteSlot.appendChild(hint);
            }
            parentEl.appendChild(noteSlot);
        };

        // 8. Inputs & Outputs (collapsed by default, smart 5-row fold, on-demand paging for large txs)
        var IO_FOLD_THRESHOLD = 6;
        var IO_FOLD_KEEP = 5;
        var allIoCards = [];
        var syncExpandAllBtn = null;
        var formatTypeSummary = function(counts) {
            if (!Array.isArray(counts) || counts.length === 0) return null;
            var parts = [];
            for (var ti = 0; ti < counts.length && ti < 4; ti++) {
                parts.push(Number(counts[ti].count).toLocaleString() + ' ' + counts[ti].label);
            }
            if (counts.length > 4) parts.push('+' + (counts.length - 4) + ' more');
            return parts.join(' \u00b7 ');
        };

        var buildInputCard = function(inp, startFolded) {
            var card = document.createElement('div');
            card.className = 'txa-io-card' + (startFolded ? ' folded' : '');
            var openKey = 'in:' + inp.index;

            var btn = document.createElement('button');
            btn.type = 'button';
            btn.className = 'txa-io-head';
            var left = document.createElement('div');
            left.className = 'txa-io-left';
            var idxEl = document.createElement('span');
            idxEl.className = 'txa-io-idx';
            idxEl.textContent = '#' + inp.index;
            var bdg = document.createElement('span');
            bdg.className = 'txa-io-badge';
            bdg.textContent = inp.badge;
            var addr = document.createElement('span');
            addr.className = 'txa-io-addr';
            addr.textContent = inp.address ? shortAddr(inp.address)
                : (inp.prevout_txid ? (inp.prevout_txid.substring(0, 10) + '\u2026:' + inp.prevout_vout) : '');
            left.appendChild(idxEl);
            left.appendChild(bdg);
            if (addr.textContent) left.appendChild(addr);

            var right = document.createElement('div');
            right.className = 'txa-io-right';
            if (inp.value_sats != null) {
                var valS = document.createElement('span');
                valS.textContent = fmtBtc(inp.value_sats);
                right.appendChild(valS);
            }
            var caret = document.createElement('span');
            caret.className = 'txa-caret';
            caret.textContent = 'Inspect \u25be';
            right.appendChild(caret);
            btn.appendChild(left);
            btn.appendChild(right);
            card.appendChild(btn);

            var bodyEl = document.createElement('div');
            bodyEl.className = 'txa-io-body';

            var kvRow = document.createElement('div');
            kvRow.className = 'txa-kv-row';
            if (inp.prevout_txid) {
                var pvWrap = document.createElement('div');
                var pvLbl = document.createElement('span');
                pvLbl.textContent = 'Prevout: ';
                var pvBtn = document.createElement('button');
                pvBtn.type = 'button';
                pvBtn.className = 'txa-prevout-btn';
                pvBtn.title = 'Jump to parent tx ' + inp.prevout_txid;
                pvBtn.textContent = inp.prevout_txid.substring(0, 10) + '\u2026' + inp.prevout_txid.slice(-6) + ':' + inp.prevout_vout + ' \u2197';
                pvBtn.addEventListener('click', function() { openOtherTx(inp.prevout_txid); });
                pvWrap.appendChild(pvLbl);
                pvWrap.appendChild(pvBtn);
                kvRow.appendChild(pvWrap);
            }
            if (inp.address && inp.prevout_txid) {
                var adWrap = document.createElement('div');
                var adLbl = document.createElement('span');
                adLbl.textContent = 'Address: ';
                adWrap.appendChild(adLbl);
                adWrap.appendChild(makeCopyBtn(shortAddr(inp.address), inp.address, false));
                kvRow.appendChild(adWrap);
            }
            var seqW = document.createElement('div');
            var seqL = document.createElement('span');
            seqL.textContent = 'nSequence: ';
            var seqV = document.createElement('strong');
            seqV.textContent = inp.sequence_hex + ' (' + inp.sequence_label + ')';
            seqW.appendChild(seqL);
            seqW.appendChild(seqV);
            kvRow.appendChild(seqW);

            var shW = document.createElement('div');
            var shL = document.createElement('span');
            shL.textContent = 'SigHash: ';
            var shV = document.createElement('strong');
            shV.textContent = inp.sighash_label;
            shW.appendChild(shL);
            shW.appendChild(shV);
            kvRow.appendChild(shW);
            bodyEl.appendChild(kvRow);

            if (inp.pq_note) {
                var pqWrap = document.createElement('div');
                var pqP = document.createElement('span');
                pqP.className = 'txa-pill ' + (inp.pq_status || 'info');
                pqP.textContent = inp.pq_note;
                pqWrap.appendChild(pqP);
                bodyEl.appendChild(pqWrap);
            }

            if (Array.isArray(inp.stack) && inp.stack.length > 0) {
                var isSegwitIn = inp.badge.indexOf('P2W') === 0 || inp.badge.indexOf('P2TR') === 0 || inp.badge.indexOf('P2SH-P2W') === 0;
                var totalStackCount = (typeof inp.stack_total === 'number' && inp.stack_total > 0) ? inp.stack_total : inp.stack.length;
                var isMobileViewport = (typeof window !== 'undefined' && window.innerWidth <= 640);
                var stackVisible = !(isMobileViewport && (totalStackCount > 2 || inp.script_bytes > 0));
                var stLabel = document.createElement('div');
                stLabel.className = 'txa-sub-label';
                var stLabelL = document.createElement('span');
                stLabelL.textContent = isSegwitIn ? 'Witness Stack' : 'Unlocking Stack';
                var stLabelRight = document.createElement('span');
                stLabelRight.style.cssText = 'display:inline-flex;align-items:center;gap:8px;';
                var stLabelCount = document.createElement('span');
                stLabelCount.textContent = totalStackCount === 1 ? '1 item' : (Number(totalStackCount).toLocaleString() + ' items');
                var stToggleBtn = document.createElement('button');
                stToggleBtn.type = 'button';
                stToggleBtn.className = 'txa-btn accent';
                stLabelRight.appendChild(stLabelCount);
                stLabelRight.appendChild(stToggleBtn);
                stLabel.appendChild(stLabelL);
                stLabel.appendChild(stLabelRight);
                bodyEl.appendChild(stLabel);

                var renderStackItemNode = function(entry, inputIndex) {
                    var item = document.createElement('div');
                    item.className = 'txa-stack-item';
                    var sh = document.createElement('div');
                    sh.className = 'txa-stack-head';
                    var sl = document.createElement('span');
                    sl.className = 'txa-stack-label';
                    var idxTag = (entry.index_end != null && entry.index_end > entry.index)
                        ? ('[' + entry.index + '..' + entry.index_end + '] ')
                        : ('[' + entry.index + '] ');
                    sl.textContent = idxTag + entry.label;
                    var shRight = document.createElement('span');
                    shRight.className = 'txa-stack-head-right';
                    var ss = document.createElement('span');
                    ss.className = 'txa-stack-size';
                    ss.textContent = entry.size_label;
                    shRight.appendChild(ss);

                    var expandedWrap = null;
                    var expandBtn = null;
                    if (entry.expandable_count && entry.expandable_count > 0 && inputIndex != null) {
                        expandBtn = document.createElement('button');
                        expandBtn.type = 'button';
                        expandBtn.className = 'txa-btn accent';
                        expandBtn.textContent = 'Expand ' + Number(entry.expandable_count).toLocaleString() + ' items \u25be';
                        shRight.appendChild(expandBtn);
                    }
                    sh.appendChild(sl);
                    sh.appendChild(shRight);
                    var se = document.createElement('div');
                    se.className = 'txa-stack-explain';
                    se.textContent = entry.explain;
                    item.appendChild(sh);
                    item.appendChild(se);

                    if (entry.display_hex) {
                        var hexLine = document.createElement('div');
                        hexLine.className = 'txa-stack-hex';
                        var hexText = document.createElement('span');
                        hexText.textContent = entry.display_hex;
                        hexLine.appendChild(hexText);
                        if (entry.copy_hex) {
                            hexLine.appendChild(makeCopyBtn('Copy', entry.copy_hex, true));
                        }
                        item.appendChild(hexLine);
                    }

                    if (expandBtn) {
                        var stackLoaded = 0;
                        var stackTotal = entry.expandable_count;
                        var stackExpanded = false;
                        var stackLoading = false;
                        var loadMoreStackBtn = null;

                        var syncMoreStackBtn = function() {
                            if (!expandedWrap) return;
                            var rem = Math.max(0, stackTotal - stackLoaded);
                            if (rem <= 0) {
                                if (loadMoreStackBtn && loadMoreStackBtn.parentNode) {
                                    loadMoreStackBtn.parentNode.removeChild(loadMoreStackBtn);
                                }
                                loadMoreStackBtn = null;
                                return;
                            }
                            if (!loadMoreStackBtn) {
                                loadMoreStackBtn = document.createElement('button');
                                loadMoreStackBtn.type = 'button';
                                loadMoreStackBtn.className = 'txa-fold-btn';
                                loadMoreStackBtn.addEventListener('click', function() { fetchStackSlice(); });
                                expandedWrap.appendChild(loadMoreStackBtn);
                            }
                            var step = Math.min(64, rem);
                            loadMoreStackBtn.textContent = rem <= 64
                                ? ('Load remaining ' + rem + ' stack items \u25be')
                                : ('Load next ' + step + ' stack items (' + rem.toLocaleString() + ' remaining) \u25be');
                        };

                        var fetchStackSlice = function() {
                            if (stackLoading) return;
                            stackLoading = true;
                            if (stackLoaded === 0) {
                                expandBtn.textContent = 'Loading stack\u2026';
                            } else if (loadMoreStackBtn) {
                                loadMoreStackBtn.textContent = 'Loading stack items\u2026';
                            }
                            var url = '/api/stats/tx/' + encodeURIComponent(txid)
                                + '/stack?index=' + encodeURIComponent(inputIndex)
                                + '&offset=' + encodeURIComponent(stackLoaded)
                                + '&limit=64';
                            fetch(url)
                                .then(function(r) { return r.ok ? r.json() : null; })
                                .then(function(pageData) {
                                    stackLoading = false;
                                    if (!pageData || !Array.isArray(pageData.items) || pageData.items.length === 0) {
                                        expandBtn.textContent = stackExpanded ? 'Collapse \u25b4' : ('Expand ' + Number(entry.expandable_count).toLocaleString() + ' items \u25be');
                                        syncMoreStackBtn();
                                        return;
                                    }
                                    if (!expandedWrap) {
                                        expandedWrap = document.createElement('div');
                                        expandedWrap.className = 'txa-stack-expanded';
                                        item.appendChild(expandedWrap);
                                    }
                                    for (var k = 0; k < pageData.items.length; k++) {
                                        var childNode = renderStackItemNode(pageData.items[k], null);
                                        if (loadMoreStackBtn && loadMoreStackBtn.parentNode === expandedWrap) {
                                            expandedWrap.insertBefore(childNode, loadMoreStackBtn);
                                        } else {
                                            expandedWrap.appendChild(childNode);
                                        }
                                    }
                                    stackLoaded += pageData.items.length;
                                    if (typeof pageData.total === 'number' && pageData.total > 0) stackTotal = pageData.total;
                                    stackExpanded = true;
                                    expandedWrap.style.display = '';
                                    expandBtn.textContent = 'Collapse \u25b4';
                                    syncMoreStackBtn();
                                })
                                .catch(function() {
                                    stackLoading = false;
                                    expandBtn.textContent = stackExpanded ? 'Collapse \u25b4' : ('Expand ' + Number(entry.expandable_count).toLocaleString() + ' items \u25be');
                                    syncMoreStackBtn();
                                });
                        };

                        expandBtn.addEventListener('click', function() {
                            if (stackLoaded === 0) {
                                fetchStackSlice();
                                return;
                            }
                            stackExpanded = !stackExpanded;
                            if (expandedWrap) expandedWrap.style.display = stackExpanded ? '' : 'none';
                            expandBtn.textContent = stackExpanded
                                ? 'Collapse \u25b4'
                                : ('Expand ' + Number(entry.expandable_count).toLocaleString() + ' items \u25be');
                        });
                    }
                    return item;
                };

                var stList = document.createElement('div');
                stList.className = 'txa-stack-list';
                for (var si = 0; si < inp.stack.length; si++) {
                    stList.appendChild(renderStackItemNode(inp.stack[si], inp.index));
                }
                var syncStackVis = function() {
                    stList.style.display = stackVisible ? '' : 'none';
                    stToggleBtn.textContent = stackVisible ? 'Hide \u25b4' : 'Show \u25be';
                };
                syncStackVis();
                stToggleBtn.addEventListener('click', function() {
                    stackVisible = !stackVisible;
                    syncStackVis();
                });
                bodyEl.appendChild(stList);
            }

            buildAsmSection(bodyEl, inp.asm, {
                side: 'in',
                index: inp.index,
                totalOps: inp.total_ops,
                scriptBytes: inp.script_bytes,
                scriptLabel: inp.script_label || null,
                scriptExplain: inp.script_explain || null,
                foldedAsm: inp.folded_asm || null,
                scriptSummary: inp.script_summary || null
            });
            card.appendChild(bodyEl);

            var setOpen = function(open) {
                card.classList.toggle('open', open);
                caret.textContent = open ? 'Hide \u25b4' : 'Inspect \u25be';
                if (open) openKeys.add(openKey);
                else openKeys.delete(openKey);
            };
            if (openKeys.has(openKey)) setOpen(true);
            btn.addEventListener('click', function() {
                setOpen(!card.classList.contains('open'));
                if (syncExpandAllBtn) syncExpandAllBtn();
            });
            allIoCards.push({ card: card, setOpen: setOpen });
            return card;
        };

        var buildOutputCard = function(out, startFolded) {
            var card = document.createElement('div');
            card.className = 'txa-io-card' + (startFolded ? ' folded' : '');
            var openKey = 'out:' + out.index;

            var btn = document.createElement('button');
            btn.type = 'button';
            btn.className = 'txa-io-head';
            var left = document.createElement('div');
            left.className = 'txa-io-left';
            var idxEl = document.createElement('span');
            idxEl.className = 'txa-io-idx';
            idxEl.textContent = '#' + out.index;
            var bdg = document.createElement('span');
            bdg.className = 'txa-io-badge';
            if (out.is_reused) bdg.style.color = '#efa1a1';
            bdg.textContent = out.badge;
            left.appendChild(idxEl);
            left.appendChild(bdg);
            if (out.address) {
                var addr = document.createElement('span');
                addr.className = 'txa-io-addr' + (out.badge.indexOf('OP_RETURN') === 0 ? ' muted' : '');
                addr.textContent = shortAddr(out.address);
                left.appendChild(addr);
            }

            var right = document.createElement('div');
            right.className = 'txa-io-right';
            if (out.spent === false || out.spent === true) {
                var spentPill = document.createElement('span');
                spentPill.className = 'txa-spent-pill ' + (out.spent ? 'spent' : 'unspent');
                spentPill.textContent = out.spent ? 'Spent' : 'Unspent';
                spentPill.title = out.spent
                    ? (tx.confirmed
                        ? 'Spent: this output has already been consumed by a later transaction.'
                        : 'Spent in mempool: consumed by an unconfirmed child transaction.')
                    : (tx.confirmed
                        ? 'Unspent: this output is currently live in the UTXO set.'
                        : 'Unspent: waiting in the mempool and not yet spent by a child transaction.');
                right.appendChild(spentPill);
            }
            var valS = document.createElement('span');
            if (out.value_sats === 0 && out.badge.indexOf('OP_RETURN') === 0) {
                valS.className = 'txa-io-val-muted';
                valS.textContent = '0 BTC \u00b7 unspendable';
            } else {
                valS.textContent = fmtBtc(out.value_sats);
            }
            var caret = document.createElement('span');
            caret.className = 'txa-caret';
            caret.textContent = 'Inspect \u25be';
            right.appendChild(valS);
            right.appendChild(caret);
            btn.appendChild(left);
            btn.appendChild(right);
            card.appendChild(btn);

            var bodyEl = document.createElement('div');
            bodyEl.className = 'txa-io-body';

            var hasAddrRow = out.address && out.address.charAt(0) !== '"' && out.badge.indexOf('OP_RETURN') !== 0;
            if (hasAddrRow || out.spent === false || out.spent === true) {
                var outMetaRow = document.createElement('div');
                outMetaRow.className = 'txa-kv-row';
                if (hasAddrRow) {
                    var adWrap = document.createElement('div');
                    var adLbl = document.createElement('span');
                    adLbl.textContent = 'Address: ';
                    adWrap.appendChild(adLbl);
                    adWrap.appendChild(makeCopyBtn(out.address, out.address, false));
                    outMetaRow.appendChild(adWrap);
                }
                if (out.spent === false || out.spent === true) {
                    var utxoWrap = document.createElement('div');
                    var utxoLbl = document.createElement('span');
                    utxoLbl.textContent = 'UTXO Status: ';
                    var utxoVal = document.createElement('strong');
                    utxoVal.style.color = out.spent ? 'rgba(241,245,249,0.82)' : '#7ed4ab';
                    utxoVal.textContent = out.spent
                        ? (tx.confirmed ? 'Spent' : 'Spent in mempool')
                        : (tx.confirmed ? 'Unspent' : 'Unspent in mempool');
                    utxoWrap.appendChild(utxoLbl);
                    utxoWrap.appendChild(utxoVal);
                    outMetaRow.appendChild(utxoWrap);
                }
                bodyEl.appendChild(outMetaRow);
            }
            if (out.pq_note) {
                var pqW = document.createElement('div');
                var pqP = document.createElement('span');
                pqP.className = 'txa-pill ' + (out.pq_status || 'info');
                pqP.textContent = out.pq_note;
                pqW.appendChild(pqP);
                bodyEl.appendChild(pqW);
            }
            buildAsmSection(bodyEl, out.asm, {
                side: 'out',
                index: out.index,
                totalOps: out.total_ops,
                scriptBytes: out.script_bytes,
                scriptLabel: null,
                scriptExplain: out.script_explain || null,
                foldedAsm: out.folded_asm || null,
                scriptSummary: out.script_summary || null
            });
            card.appendChild(bodyEl);

            var setOpen = function(open) {
                card.classList.toggle('open', open);
                caret.textContent = open ? 'Hide \u25b4' : 'Inspect \u25be';
                if (open) openKeys.add(openKey);
                else openKeys.delete(openKey);
            };
            if (openKeys.has(openKey)) setOpen(true);
            btn.addEventListener('click', function() {
                setOpen(!card.classList.contains('open'));
                if (syncExpandAllBtn) syncExpandAllBtn();
            });
            allIoCards.push({ card: card, setOpen: setOpen });
            return card;
        };

        if (an && Array.isArray(an.inputs) && an.inputs.length > 0) {
            var inHdr = document.createElement('div');
            inHdr.className = 'txa-sec-row';
            var inLeft = document.createElement('div');
            inLeft.className = 'txa-sec-left';
            var inTitle = document.createElement('span');
            inTitle.className = 'txa-sec-title';
            inTitle.textContent = 'Inputs (' + Number(an.total_inputs || an.inputs.length).toLocaleString() + ')';
            inLeft.appendChild(inTitle);
            if ((an.total_inputs || an.inputs.length) > 1) {
                var inSumStr = formatTypeSummary(an.input_type_counts);
                if (inSumStr) {
                    var inSumPill = document.createElement('span');
                    inSumPill.className = 'txa-type-summary';
                    inSumPill.textContent = inSumStr;
                    inLeft.appendChild(inSumPill);
                }
            }
            inHdr.appendChild(inLeft);

            var toggleAllBtn = document.createElement('button');
            toggleAllBtn.type = 'button';
            toggleAllBtn.className = 'txa-btn accent';
            toggleAllBtn.textContent = 'Expand all scripts';
            syncExpandAllBtn = function() {
                var visibleCards = allIoCards.filter(function(c) { return !c.card.classList.contains('folded'); });
                var anyClosed = visibleCards.some(function(c) { return !c.card.classList.contains('open'); });
                toggleAllBtn.textContent = anyClosed ? 'Expand all scripts' : 'Collapse all scripts';
            };
            toggleAllBtn.addEventListener('click', function() {
                var visibleCards = allIoCards.filter(function(c) { return !c.card.classList.contains('folded'); });
                var anyClosed = visibleCards.some(function(c) { return !c.card.classList.contains('open'); });
                for (var ci = 0; ci < visibleCards.length; ci++) {
                    visibleCards[ci].setOpen(anyClosed);
                }
                syncExpandAllBtn();
            });
            inHdr.appendChild(toggleAllBtn);
            root.appendChild(inHdr);

            var inList = document.createElement('div');
            inList.className = 'txa-io-list';
            var inUnfolded = Boolean(viewState && viewState.inUnfolded);
            var foldIn = an.inputs.length > IO_FOLD_THRESHOLD && !inUnfolded;
            var foldedInCards = [];
            for (var ii = 0; ii < an.inputs.length; ii++) {
                var inCard = buildInputCard(an.inputs[ii], foldIn && ii >= IO_FOLD_KEEP);
                if (ii >= IO_FOLD_KEEP && an.inputs.length > IO_FOLD_THRESHOLD) foldedInCards.push(inCard);
                inList.appendChild(inCard);
            }

            var loadedInputs = an.inputs.length;
            var totalInputs = an.total_inputs || loadedInputs;
            var inFoldBtn = null;
            var loadMoreInBtn = null;
            var syncInFoldLabel = function() {
                if (!inFoldBtn) return;
                var totalSuffix = totalInputs > loadedInputs ? (' (' + Number(totalInputs).toLocaleString() + ' total)') : '';
                inFoldBtn.textContent = inUnfolded
                    ? 'Show fewer inputs \u25b4'
                    : ('Show ' + foldedInCards.length + ' more inputs' + totalSuffix + ' \u25be');
            };
            var syncLoadMoreInLabel = function() {
                if (!loadMoreInBtn) return;
                var rem = Math.max(0, totalInputs - loadedInputs);
                if (rem <= 0) {
                    if (loadMoreInBtn.parentNode) loadMoreInBtn.parentNode.removeChild(loadMoreInBtn);
                    return;
                }
                var nextEnd = Math.min(totalInputs, loadedInputs + 25);
                var count = nextEnd - loadedInputs;
                loadMoreInBtn.textContent = 'Load next ' + count + ' inputs (#' + loadedInputs + '\u2013#' + (nextEnd - 1) + ' of ' + Number(totalInputs).toLocaleString() + ') \u25be';
                loadMoreInBtn.style.display = (foldedInCards.length > 0 && !inUnfolded) ? 'none' : '';
            };

            if (foldedInCards.length > 0) {
                inFoldBtn = document.createElement('button');
                inFoldBtn.type = 'button';
                inFoldBtn.className = 'txa-fold-btn';
                syncInFoldLabel();
                inFoldBtn.addEventListener('click', function() {
                    inUnfolded = !inUnfolded;
                    if (viewState) viewState.inUnfolded = inUnfolded;
                    for (var fi2 = 0; fi2 < foldedInCards.length; fi2++) {
                        foldedInCards[fi2].classList.toggle('folded', !inUnfolded);
                    }
                    syncInFoldLabel();
                    syncLoadMoreInLabel();
                    if (syncExpandAllBtn) syncExpandAllBtn();
                });
                inList.appendChild(inFoldBtn);
            }
            if (totalInputs > loadedInputs) {
                loadMoreInBtn = document.createElement('button');
                loadMoreInBtn.type = 'button';
                loadMoreInBtn.className = 'txa-fold-btn';
                var loadingIn = false;
                syncLoadMoreInLabel();
                loadMoreInBtn.addEventListener('click', function() {
                    if (loadingIn) return;
                    loadingIn = true;
                    loadMoreInBtn.textContent = 'Loading inputs from node\u2026';
                    var url = '/api/stats/tx/' + encodeURIComponent(txid) + '/io?side=in&offset=' + encodeURIComponent(loadedInputs) + '&limit=25';
                    fetch(url)
                        .then(function(r) { return r.ok ? r.json() : null; })
                        .then(function(pageData) {
                            loadingIn = false;
                            if (!pageData || !Array.isArray(pageData.inputs) || pageData.inputs.length === 0) {
                                syncLoadMoreInLabel();
                                return;
                            }
                            var anchor = inFoldBtn || loadMoreInBtn;
                            for (var pi = 0; pi < pageData.inputs.length; pi++) {
                                var newCard = buildInputCard(pageData.inputs[pi], !inUnfolded);
                                foldedInCards.push(newCard);
                                inList.insertBefore(newCard, anchor);
                            }
                            loadedInputs += pageData.inputs.length;
                            syncInFoldLabel();
                            syncLoadMoreInLabel();
                            if (syncExpandAllBtn) syncExpandAllBtn();
                        })
                        .catch(function() {
                            loadingIn = false;
                            syncLoadMoreInLabel();
                        });
                });
                inList.appendChild(loadMoreInBtn);
            }
            root.appendChild(inList);
        }

        if (an && Array.isArray(an.outputs) && an.outputs.length > 0) {
            var outHdr = document.createElement('div');
            outHdr.className = 'txa-sec-row';
            var outLeft = document.createElement('div');
            outLeft.className = 'txa-sec-left';
            var outTitle = document.createElement('span');
            outTitle.className = 'txa-sec-title';
            outTitle.textContent = 'Outputs (' + Number(an.total_outputs || an.outputs.length).toLocaleString() + ')';
            outLeft.appendChild(outTitle);
            if ((an.total_outputs || an.outputs.length) > 1) {
                var outSumStr = formatTypeSummary(an.output_type_counts);
                if (outSumStr) {
                    var outSumPill = document.createElement('span');
                    outSumPill.className = 'txa-type-summary';
                    outSumPill.textContent = outSumStr;
                    outLeft.appendChild(outSumPill);
                }
            }
            outHdr.appendChild(outLeft);
            root.appendChild(outHdr);

            var outList = document.createElement('div');
            outList.className = 'txa-io-list';
            var outUnfolded = Boolean(viewState && viewState.outUnfolded);
            var foldOut = an.outputs.length > IO_FOLD_THRESHOLD && !outUnfolded;
            var foldedOutCards = [];
            for (var oi = 0; oi < an.outputs.length; oi++) {
                var outCard = buildOutputCard(an.outputs[oi], foldOut && oi >= IO_FOLD_KEEP);
                if (oi >= IO_FOLD_KEEP && an.outputs.length > IO_FOLD_THRESHOLD) foldedOutCards.push(outCard);
                outList.appendChild(outCard);
            }

            var loadedOutputs = an.outputs.length;
            var totalOutputs = an.total_outputs || loadedOutputs;
            var outFoldBtn = null;
            var loadMoreOutBtn = null;
            var syncOutFoldLabel = function() {
                if (!outFoldBtn) return;
                var totalSuffix = totalOutputs > loadedOutputs ? (' (' + Number(totalOutputs).toLocaleString() + ' total)') : '';
                outFoldBtn.textContent = outUnfolded
                    ? 'Show fewer outputs \u25b4'
                    : ('Show ' + foldedOutCards.length + ' more outputs' + totalSuffix + ' \u25be');
            };
            var syncLoadMoreOutLabel = function() {
                if (!loadMoreOutBtn) return;
                var rem = Math.max(0, totalOutputs - loadedOutputs);
                if (rem <= 0) {
                    if (loadMoreOutBtn.parentNode) loadMoreOutBtn.parentNode.removeChild(loadMoreOutBtn);
                    return;
                }
                var nextEnd = Math.min(totalOutputs, loadedOutputs + 25);
                var count = nextEnd - loadedOutputs;
                loadMoreOutBtn.textContent = 'Load next ' + count + ' outputs (#' + loadedOutputs + '\u2013#' + (nextEnd - 1) + ' of ' + Number(totalOutputs).toLocaleString() + ') \u25be';
                loadMoreOutBtn.style.display = (foldedOutCards.length > 0 && !outUnfolded) ? 'none' : '';
            };

            if (foldedOutCards.length > 0) {
                outFoldBtn = document.createElement('button');
                outFoldBtn.type = 'button';
                outFoldBtn.className = 'txa-fold-btn';
                syncOutFoldLabel();
                outFoldBtn.addEventListener('click', function() {
                    outUnfolded = !outUnfolded;
                    if (viewState) viewState.outUnfolded = outUnfolded;
                    for (var fo2 = 0; fo2 < foldedOutCards.length; fo2++) {
                        foldedOutCards[fo2].classList.toggle('folded', !outUnfolded);
                    }
                    syncOutFoldLabel();
                    syncLoadMoreOutLabel();
                    if (syncExpandAllBtn) syncExpandAllBtn();
                });
                outList.appendChild(outFoldBtn);
            }
            if (totalOutputs > loadedOutputs) {
                loadMoreOutBtn = document.createElement('button');
                loadMoreOutBtn.type = 'button';
                loadMoreOutBtn.className = 'txa-fold-btn';
                var loadingOut = false;
                syncLoadMoreOutLabel();
                loadMoreOutBtn.addEventListener('click', function() {
                    if (loadingOut) return;
                    loadingOut = true;
                    loadMoreOutBtn.textContent = 'Loading outputs from node\u2026';
                    var url = '/api/stats/tx/' + encodeURIComponent(txid) + '/io?side=out&offset=' + encodeURIComponent(loadedOutputs) + '&limit=25';
                    fetch(url)
                        .then(function(r) { return r.ok ? r.json() : null; })
                        .then(function(pageData) {
                            loadingOut = false;
                            if (!pageData || !Array.isArray(pageData.outputs) || pageData.outputs.length === 0) {
                                syncLoadMoreOutLabel();
                                return;
                            }
                            var anchor = outFoldBtn || loadMoreOutBtn;
                            for (var po = 0; po < pageData.outputs.length; po++) {
                                var newCard = buildOutputCard(pageData.outputs[po], !outUnfolded);
                                foldedOutCards.push(newCard);
                                outList.insertBefore(newCard, anchor);
                            }
                            loadedOutputs += pageData.outputs.length;
                            syncOutFoldLabel();
                            syncLoadMoreOutLabel();
                            if (syncExpandAllBtn) syncExpandAllBtn();
                        })
                        .catch(function() {
                            loadingOut = false;
                            syncLoadMoreOutLabel();
                        });
                });
                outList.appendChild(loadMoreOutBtn);
            }
            root.appendChild(outList);
        }
        if (syncExpandAllBtn) syncExpandAllBtn();

        // 9. Raw Hex collapsible drawer (fixed-height inspector + click-to-pin + debounced hover)
        if (an && an.wire_hex && Array.isArray(an.wire_hex.slices) && an.wire_hex.slices.length > 0) {
            var wh = an.wire_hex;
            var hexCard = document.createElement('div');
            hexCard.className = 'txa-io-card';

            var hexBtn = document.createElement('button');
            hexBtn.type = 'button';
            hexBtn.className = 'txa-io-head';
            var hLeft = document.createElement('div');
            hLeft.className = 'txa-io-left';
            var hTitle = document.createElement('span');
            hTitle.className = 'txa-sec-title';
            hTitle.textContent = 'Raw Hex';
            var hSize = document.createElement('span');
            hSize.className = 'txa-chip';
            hSize.textContent = Number(wh.total_bytes).toLocaleString() + ' B';
            hLeft.appendChild(hTitle);
            hLeft.appendChild(hSize);
            var hRight = document.createElement('div');
            hRight.className = 'txa-io-right';
            var hCaret = document.createElement('span');
            hCaret.className = 'txa-caret';
            hCaret.textContent = 'Inspect bytes \u25be';
            hRight.appendChild(hCaret);
            hexBtn.appendChild(hLeft);
            hexBtn.appendChild(hRight);
            hexCard.appendChild(hexBtn);

            var hexBody = document.createElement('div');
            hexBody.className = 'txa-io-body';

            var inspector = document.createElement('div');
            inspector.className = 'txa-hex-inspector';
            var inspLeft = document.createElement('div');
            inspLeft.className = 'txa-hex-left';
            var inspTitle = document.createElement('div');
            inspTitle.className = 'txa-hex-title';
            var inspDesc = document.createElement('div');
            inspDesc.className = 'txa-hex-desc';
            inspLeft.appendChild(inspTitle);
            inspLeft.appendChild(inspDesc);
            var inspMeta = document.createElement('div');
            inspMeta.className = 'txa-hex-meta';
            var inspMetaRow = document.createElement('div');
            inspMetaRow.className = 'txa-hex-meta-row';
            var inspPin = document.createElement('span');
            inspPin.className = 'txa-hex-pin';
            inspPin.textContent = 'Pinned';
            inspPin.style.display = 'none';
            var inspRange = document.createElement('span');
            inspRange.className = 'txa-chip';
            inspMetaRow.appendChild(inspPin);
            inspMetaRow.appendChild(inspRange);
            var inspWu = document.createElement('span');
            inspMeta.appendChild(inspMetaRow);
            inspMeta.appendChild(inspWu);
            inspector.appendChild(inspLeft);
            inspector.appendChild(inspMeta);
            hexBody.appendChild(inspector);

            var stream = document.createElement('div');
            stream.className = 'txa-hex-stream';
            var hexNodes = [];
            var activeHxIdx = -1;
            var pinnedHxIdx = -1;
            var hoverHxTimer = null;

            var selectSlice = function(idx) {
                if (activeHxIdx === idx) return;
                if (activeHxIdx >= 0 && hexNodes[activeHxIdx]) hexNodes[activeHxIdx].classList.remove('active');
                activeHxIdx = idx;
                var sl = wh.slices[idx];
                if (!sl) return;
                if (hexNodes[idx]) hexNodes[idx].classList.add('active');
                inspTitle.textContent = sl.title;
                inspTitle.title = sl.title;
                inspDesc.textContent = sl.desc;
                inspDesc.title = sl.desc;
                var endByte = sl.byte_start + Math.max(0, sl.byte_len - 1);
                inspRange.textContent = sl.byte_len === 1
                    ? ('byte ' + sl.byte_start + ' \u00b7 1 B')
                    : ('bytes ' + sl.byte_start + '\u2013' + endByte + ' \u00b7 ' + Number(sl.byte_len).toLocaleString() + ' B');
                inspWu.className = 'txa-wu ' + (sl.is_witness ? 'wit' : 'base');
                inspWu.textContent = sl.is_witness ? 'Witness \u00b7 1 WU/B' : 'Base \u00b7 4 WU/B';
            };
            var kindToHexCls = {
                meta: 'txa-hx-meta', marker: 'txa-hx-marker', 'in': 'txa-hx-in',
                out: 'txa-hx-out', wit: 'txa-hx-wit', lock: 'txa-hx-lock'
            };
            for (var si2 = 0; si2 < wh.slices.length; si2++) {
                var sl = wh.slices[si2];
                var hSp = document.createElement('span');
                hSp.className = 'txa-hx ' + (kindToHexCls[sl.kind] || 'txa-hx-in');
                hSp.setAttribute('data-hx-idx', String(si2));
                hSp.textContent = sl.display_hex;
                hexNodes.push(hSp);
                stream.appendChild(hSp);
            }
            stream.addEventListener('mouseover', function(e) {
                if (pinnedHxIdx >= 0) return;
                var target = e.target;
                if (!target || !target.getAttribute) return;
                var rawIdx = target.getAttribute('data-hx-idx');
                if (rawIdx == null) return;
                var idx = Number(rawIdx);
                if (!isFinite(idx) || idx === activeHxIdx) return;
                if (hoverHxTimer) clearTimeout(hoverHxTimer);
                hoverHxTimer = setTimeout(function() {
                    hoverHxTimer = null;
                    if (pinnedHxIdx < 0) selectSlice(idx);
                }, 40);
            });
            stream.addEventListener('mouseleave', function() {
                if (hoverHxTimer) {
                    clearTimeout(hoverHxTimer);
                    hoverHxTimer = null;
                }
            });
            stream.addEventListener('click', function(e) {
                var target = e.target;
                if (!target || !target.getAttribute) return;
                var rawIdx = target.getAttribute('data-hx-idx');
                if (rawIdx == null) return;
                var idx = Number(rawIdx);
                if (!isFinite(idx)) return;
                if (hoverHxTimer) {
                    clearTimeout(hoverHxTimer);
                    hoverHxTimer = null;
                }
                if (pinnedHxIdx === idx) {
                    pinnedHxIdx = -1;
                    inspPin.style.display = 'none';
                } else {
                    pinnedHxIdx = idx;
                    inspPin.style.display = '';
                    selectSlice(idx);
                }
            });
            selectSlice(0);
            hexBody.appendChild(stream);

            var legRow = document.createElement('div');
            legRow.className = 'txa-hex-legend';
            var legItems = document.createElement('div');
            legItems.style.cssText = 'display:flex;flex-wrap:wrap;gap:10px;align-items:center;';
            var legendDefs = [
                ['#edc474', 'Version'], ['#5ba0cf', 'SegWit'], ['#8dc3e6', 'Inputs'],
                ['#7ed4ab', 'Outputs'], ['#b794f4', 'Witness'], ['#e8643a', 'LockTime']
            ];
            for (var ldi = 0; ldi < legendDefs.length; ldi++) {
                if (legendDefs[ldi][1] === 'SegWit' && !wh.is_segwit) continue;
                if (legendDefs[ldi][1] === 'Witness' && !wh.is_segwit) continue;
                var lItem = document.createElement('span');
                var lDot = document.createElement('span');
                lDot.className = 'txa-dot';
                lDot.style.background = legendDefs[ldi][0];
                lItem.appendChild(lDot);
                lItem.appendChild(document.createTextNode(legendDefs[ldi][1]));
                legItems.appendChild(lItem);
            }
            var pinHint = document.createElement('span');
            pinHint.className = 'txa-hint';
            pinHint.textContent = 'Hover to inspect \u00b7 click to pin';
            legItems.appendChild(pinHint);
            legRow.appendChild(legItems);
            if (wh.copy_hex) {
                legRow.appendChild(makeCopyBtn('Copy raw hex', wh.copy_hex, false));
            }
            hexBody.appendChild(legRow);

            hexCard.appendChild(hexBody);
            var setHexOpen = function(open) {
                hexCard.classList.toggle('open', open);
                hCaret.textContent = open ? 'Hide bytes \u25b4' : 'Inspect bytes \u25be';
                if (open) openKeys.add('rawhex');
                else openKeys.delete('rawhex');
            };
            if (openKeys.has('rawhex')) setHexOpen(true);
            hexBtn.addEventListener('click', function() {
                setHexOpen(!hexCard.classList.contains('open'));
            });
            root.appendChild(hexCard);
        }

        // 10. Compact interactive Self-Custody & Privacy Check chips (horizontal scroll rail)
        if (an && Array.isArray(an.audit) && an.audit.length > 0) {
            var audSec = document.createElement('div');
            audSec.className = 'txa-sec-row';
            var audT = document.createElement('span');
            audT.className = 'txa-sec-title';
            audT.textContent = 'Self-Custody & Privacy Check';
            var audHint = document.createElement('span');
            audHint.className = 'txa-hint';
            audHint.textContent = 'Click or hover a tag to inspect';
            audSec.appendChild(audT);
            audSec.appendChild(audHint);
            root.appendChild(audSec);

            var audGrid = document.createElement('div');
            audGrid.className = 'txa-audit-grid';
            var audDetailSlot = document.createElement('div');
            var audBtns = [];
            var activeAudIdx = -1;

            var setActiveAudit = function(idx) {
                if (activeAudIdx >= 0 && audBtns[activeAudIdx]) audBtns[activeAudIdx].classList.remove('active');
                activeAudIdx = idx;
                audDetailSlot.textContent = '';
                if (idx < 0 || !an.audit[idx]) return;
                var item = an.audit[idx];
                if (audBtns[idx]) audBtns[idx].classList.add('active');
                var box = document.createElement('div');
                box.className = 'txa-audit-detail ' + (item.level || 'info');
                var strong = document.createElement('strong');
                strong.textContent = item.tag + ':';
                box.appendChild(strong);
                box.appendChild(document.createTextNode(' ' + item.text));
                audDetailSlot.appendChild(box);
            };

            var iconMap = { pass: '\u2713', warn: '!', info: 'i' };
            for (var aui = 0; aui < an.audit.length; aui++) {
                (function(idx, item) {
                    var chip = document.createElement('button');
                    chip.type = 'button';
                    chip.className = 'txa-audit-chip ' + (item.level || 'info');
                    var ic = document.createElement('span');
                    ic.textContent = iconMap[item.level] || 'i';
                    var lblEl = document.createElement('span');
                    lblEl.textContent = item.tag;
                    chip.appendChild(ic);
                    chip.appendChild(lblEl);
                    chip.addEventListener('mouseenter', function() { setActiveAudit(idx); });
                    chip.addEventListener('click', function() { setActiveAudit(activeAudIdx === idx ? -1 : idx); });
                    audBtns.push(chip);
                    audGrid.appendChild(chip);
                })(aui, an.audit[aui]);
            }
            root.appendChild(audGrid);
            root.appendChild(audDetailSlot);
        }

        container.appendChild(root);
    }

    // ── Live confirmation / RBF auto-refresh while TX modal is open ────────
    var _activeModalTxid = null;
    var _activeModalLocalData = null;
    var _activeModalLastTx = null;
    var _activeModalViewState = null;
    var _modalPollTimer = null;
    var _modalRefreshInFlight = false;

    function stopTxModalLiveWatch() {
        if (_modalPollTimer) {
            clearInterval(_modalPollTimer);
            _modalPollTimer = null;
        }
        _activeModalTxid = null;
        _activeModalLocalData = null;
        _activeModalLastTx = null;
        _activeModalViewState = null;
        _modalRefreshInFlight = false;
    }

    function txLiveSignature(txObj) {
        if (!txObj) return '';
        return String(Boolean(txObj.confirmed)) + '|'
            + String(txObj.block_height || '') + '|'
            + String(txObj.confirmations || 0) + '|'
            + String(Boolean(txObj.replaced)) + '|'
            + String((txObj.rbf && txObj.rbf.final_txid) || '');
    }

    function refreshActiveModalTx(retryOnUnchanged) {
        var txid = _activeModalTxid;
        if (!txid || _modalRefreshInFlight) return;
        var modal = document.getElementById('tx-detail-modal');
        var body = document.getElementById('tx-detail-body');
        if (!modal || !body || modal.classList.contains('hidden')) {
            stopTxModalLiveWatch();
            return;
        }
        _modalRefreshInFlight = true;
        _txDetailCache.delete(txid);
        _txDetailInFlight.delete(txid);
        fetchTxDetailCached(txid)
            .then(function(freshTx) {
                _modalRefreshInFlight = false;
                if (_activeModalTxid !== txid) return;
                var changed = freshTx && txLiveSignature(freshTx) !== txLiveSignature(_activeModalLastTx);
                if (changed) {
                    var scroller = body.parentElement || body;
                    var prevScroll = scroller.scrollTop;
                    _activeModalLastTx = freshTx;
                    renderTxAnatomySurface(body, txid, freshTx, _activeModalLocalData, _activeModalViewState);
                    scroller.scrollTop = prevScroll;
                } else if (retryOnUnchanged) {
                    setTimeout(function() {
                        if (_activeModalTxid === txid) refreshActiveModalTx(false);
                    }, 1500);
                }
                if (freshTx && (freshTx.confirmed || freshTx.replaced)) {
                    if (_modalPollTimer) {
                        clearInterval(_modalPollTimer);
                        _modalPollTimer = null;
                    }
                }
            })
            .catch(function() {
                _modalRefreshInFlight = false;
            });
    }

    function startTxModalLiveWatch(txid, txObj) {
        if (_modalPollTimer) {
            clearInterval(_modalPollTimer);
            _modalPollTimer = null;
        }
        _activeModalLastTx = txObj;
        if (!txObj || txObj.confirmed || txObj.replaced) return;
        _modalPollTimer = setInterval(function() {
            if (typeof document !== 'undefined' && document.hidden) return;
            refreshActiveModalTx(false);
        }, 15000);
    }

    window.addEventListener('wehodl:tx-update', function(ev) {
        if (!_activeModalTxid) return;
        var evDetail = ev && ev.detail;
        if (!evDetail || !Array.isArray(evDetail.txids)) return;
        var target = _activeModalTxid.toLowerCase();
        for (var ui = 0; ui < evDetail.txids.length; ui++) {
            if (String(evDetail.txids[ui]).toLowerCase() === target) {
                refreshActiveModalTx(evDetail.kind === 'removed');
                return;
            }
        }
    });

    document.addEventListener('visibilitychange', function() {
        if (!document.hidden && _activeModalTxid && _activeModalLastTx && !_activeModalLastTx.confirmed && !_activeModalLastTx.replaced) {
            refreshActiveModalTx(false);
        }
    });

    // ── Transaction detail modal ────────────────────────────
    window.showTxDetail = function(txid, localData) {
        window.cancelTxPrefetch();
        stopTxModalLiveWatch();
        if (!txid) return;
        txid = String(txid).trim().toLowerCase();
        var modal = document.getElementById('tx-detail-modal');
        if (!modal) return;
        syncFullscreenOverlays();
        var reqId = ++_txDetailReqId;

        var body = document.getElementById('tx-detail-body');
        body.textContent = '';
        if (body.parentElement) body.parentElement.scrollTop = 0;

        var titleEl = document.getElementById('tx-detail-title');
        if (titleEl) {
            titleEl.textContent = 'Transaction Anatomy';
            titleEl.className = 'text-white font-semibold tracking-tight text-sm sm:text-base';
        }

        _activeModalTxid = txid;
        _activeModalLocalData = localData || null;
        _activeModalViewState = { openKeys: new Set(), inUnfolded: false, outUnfolded: false };

        var cachedTx = getCachedTxDetail(txid);
        if (cachedTx) {
            renderTxAnatomySurface(body, txid, cachedTx, localData, _activeModalViewState);
            startTxModalLiveWatch(txid, cachedTx);
            modal.classList.remove('hidden');
            syncDetailModalScrollLock();
            return;
        }

        // Instant skeleton preview while /api/stats/tx/{txid} loads
        var shortTxid = txid.length === 64 ? (txid.substring(0, 14) + '\u2026' + txid.slice(-12)) : txid;
        body.appendChild(bdCopyRow('TXID', shortTxid, txid));
        if (localData) {
            if (localData.fee != null) body.appendChild(bdRow('Fee', Number(localData.fee).toLocaleString() + ' sats'));
            if (localData.feeRate != null) body.appendChild(bdRow('Fee Rate', Number(localData.feeRate).toFixed(1) + ' sat/vB'));
            if (localData.vsize != null) body.appendChild(bdRow('Virtual Size', Number(localData.vsize).toLocaleString() + ' vB'));
        }
        var loadingRow = bdRow('', 'Inspecting transaction from node\u2026');
        body.appendChild(bdDivider());
        body.appendChild(loadingRow);
        modal.classList.remove('hidden');
        syncDetailModalScrollLock();

        fetchTxDetailCached(txid)
            .then(function(tx) {
                if (reqId !== _txDetailReqId) return;
                if (!tx) {
                    if (loadingRow && loadingRow.parentNode) loadingRow.lastChild.textContent = 'Transaction details unavailable';
                    return;
                }
                renderTxAnatomySurface(body, txid, tx, localData, _activeModalViewState);
                startTxModalLiveWatch(txid, tx);
            })
            .catch(function() {
                if (reqId !== _txDetailReqId) return;
                if (loadingRow && loadingRow.parentNode) loadingRow.lastChild.textContent = 'Transaction details unavailable';
            });
    };

    window.closeTxDetail = function() {
        _txDetailReqId++;
        stopTxModalLiveWatch();
        var modal = document.getElementById('tx-detail-modal');
        if (modal) modal.classList.add('hidden');
        syncDetailModalScrollLock();
        var tip = document.getElementById('btc-tooltip');
        if (tip) tip.classList.remove('visible');
        // Strip `&anatomy=1` when closing a deep-linked modal so refreshing
        // Heartbeat later does not pop the closed modal back open.
        if (typeof window !== 'undefined' && window.location && window.history && window.history.replaceState) {
            var s = window.location.search || '';
            if (s && /(?:^\?|&)anatomy=(?:1|true)(?:&|$)/.test(s)) {
                var kept = s.slice(1).split('&').filter(function(p) {
                    return p && p !== 'anatomy=1' && p !== 'anatomy=true';
                });
                var nextSearch = kept.length ? ('?' + kept.join('&')) : '';
                window.history.replaceState(
                    null,
                    '',
                    window.location.pathname + nextSearch + (window.location.hash || '')
                );
            }
        }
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
                e.stopPropagation();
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
    // Registry of active single-chart dataZoom callbacks (chartId -> fn).
    var chartZoomHandlers = Object.create(null);

    window.registerChartZoomHandler = function(chartId, fn) {
        if (!chartId || typeof fn !== 'function') return;
        chartZoomHandlers[chartId] = fn;
    };

    window.unregisterChartZoomHandler = function(chartId) {
        if (!chartId) return;
        delete chartZoomHandlers[chartId];
    };

    window.resetChartZoom = function(chartId) {
        var el = document.getElementById(chartId);
        if (!el || !el._chart) return;
        try {
            el._chart.dispatchAction({ type: 'dataZoom', start: 0, end: 100 });
            if (window.innerWidth >= 640) {
                el._chart.dispatchAction({
                    type: 'takeGlobalCursor',
                    key: 'dataZoomSelect',
                    dataZoomSelectActive: true
                });
            }
        } catch (_) {}
        var h = chartZoomHandlers[chartId];
        if (typeof h === 'function') {
            try { h(0, 100, NaN, NaN); } catch (_) {}
        }
    };

    function triggerDownloadUrl(url, filename) {
        var a = document.createElement('a');
        a.href = url;
        a.download = filename;
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
    }

    function fmtTipCommas(n) {
        return String(Math.floor(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
    }

    // PNG export for charts. When `metaJson` is supplied (single-chart view),
    // composites a publication-ready 2x header (title, latest reading, active
    // range/scale/MA/compare pill) and footer (wehodlbtc.com canonical path +
    // own-node verification + tip height) onto an offscreen canvas.
    window.downloadChartPNG = function(chartId, title, metaJson) {
        var el = document.getElementById(chartId);
        if (!el || !el._chart) return;
        var chartUrl = el._chart.getDataURL({
            type: 'png',
            pixelRatio: 2,
            backgroundColor: '#0d2137'
        });
        var meta = null;
        if (typeof metaJson === 'string' && metaJson.length > 0) {
            try { meta = JSON.parse(metaJson); } catch (_) { meta = null; }
        }
        var slugOrName = (meta && meta.slug)
            ? String(meta.slug).replace(/[^a-z0-9-]+/gi, '-').toLowerCase()
            : (title || 'chart').replace(/[^a-z0-9]+/gi, '-').replace(/^-|-$/g, '').toLowerCase();
        var filename = 'wehodlbtc_' + slugOrName + '.png';

        if (!meta) {
            triggerDownloadUrl(chartUrl, filename);
            return;
        }

        var img = new Image();
        img.onerror = function() {
            triggerDownloadUrl(chartUrl, filename);
        };
        img.onload = function() {
            try {
                var W = img.width;
                var H = img.height;
                var padX = 36;
                var headerH = 112;
                var footerH = 68;
                var canvas = document.createElement('canvas');
                canvas.width = W;
                canvas.height = headerH + H + footerH;
                var ctx = canvas.getContext('2d');
                if (!ctx) {
                    triggerDownloadUrl(chartUrl, filename);
                    return;
                }

                // Base background
                ctx.fillStyle = '#0d2137';
                ctx.fillRect(0, 0, canvas.width, canvas.height);

                // Top header bar
                ctx.fillStyle = '#091829';
                ctx.fillRect(0, 0, W, headerH);
                ctx.fillStyle = 'rgba(255,255,255,0.10)';
                ctx.fillRect(0, headerH - 2, W, 2);

                // Left accent stripe on header
                ctx.fillStyle = '#f7931a';
                ctx.fillRect(0, 0, 8, headerH);

                // Measure right context pill first so title and stat readout never
                // collide with or clip under the pill on narrow canvases or Compare mode.
                var parts = [];
                if (meta.range) parts.push(String(meta.range));
                if (meta.resolution) parts.push(String(meta.resolution));
                if (meta.scale) parts.push(String(meta.scale));
                if (meta.ma) parts.push(String(meta.ma));
                if (meta.compare) parts.push('+ ' + String(meta.compare));
                var pillText = parts.join('  ·  ');
                var maxPillW = Math.floor(W * 0.46);
                var pillW = 0;
                var pillX = W - padX;
                if (pillText) {
                    ctx.font = '600 20px ui-monospace, SFMono-Regular, Menlo, monospace';
                    var tw = ctx.measureText(pillText).width;
                    pillW = Math.min(tw + 32, maxPillW);
                    pillX = W - padX - pillW;
                }
                var maxLeftW = Math.max(160, pillX - padX - 20);

                // Chart title
                ctx.fillStyle = '#f8fafc';
                ctx.font = '600 32px Inter, system-ui, -apple-system, sans-serif';
                ctx.textBaseline = 'middle';
                var titleText = String(title || 'Bitcoin Chart');
                var hasLatest = meta.latest && String(meta.latest).length > 0;
                ctx.fillText(titleText, padX, hasLatest ? 42 : headerH / 2, maxLeftW);

                // Optional latest hero reading + delta under title
                if (hasLatest) {
                    var statLine = 'Latest: ' + String(meta.latest);
                    if (meta.delta) statLine += ' (' + String(meta.delta) + ')';
                    if (meta.zoomed) statLine += '  ·  Zoomed window';
                    ctx.fillStyle = '#f7931a';
                    ctx.font = '600 22px ui-monospace, SFMono-Regular, Menlo, monospace';
                    ctx.fillText(statLine, padX, 82, maxLeftW);
                }

                if (pillText && pillW > 0) {
                    ctx.font = '600 20px ui-monospace, SFMono-Regular, Menlo, monospace';
                    var pillH = 40;
                    var pillY = (headerH - pillH) / 2;
                    ctx.fillStyle = 'rgba(255,255,255,0.06)';
                    ctx.strokeStyle = 'rgba(255,255,255,0.18)';
                    ctx.lineWidth = 2;
                    ctx.beginPath();
                    if (typeof ctx.roundRect === 'function') {
                        ctx.roundRect(pillX, pillY, pillW, pillH, 20);
                    } else {
                        ctx.rect(pillX, pillY, pillW, pillH);
                    }
                    ctx.fill();
                    ctx.stroke();
                    ctx.fillStyle = 'rgba(248,250,252,0.88)';
                    ctx.fillText(pillText, pillX + 16, headerH / 2 + 1, pillW - 32);
                }

                // Chart bitmap
                ctx.drawImage(img, 0, headerH);

                // Footer bar
                var footY = headerH + H;
                ctx.fillStyle = '#081523';
                ctx.fillRect(0, footY, W, footerH);
                ctx.fillStyle = 'rgba(255,255,255,0.10)';
                ctx.fillRect(0, footY, W, 2);

                ctx.font = '600 20px ui-monospace, SFMono-Regular, Menlo, monospace';
                ctx.textBaseline = 'middle';
                var footMid = footY + footerH / 2 + 1;
                var brand = 'wehodlbtc.com';
                ctx.fillStyle = '#f7931a';
                ctx.fillText(brand, padX, footMid);
                var brandW = ctx.measureText(brand).width;
                ctx.fillStyle = 'rgba(248,250,252,0.58)';
                ctx.font = '500 20px ui-monospace, SFMono-Regular, Menlo, monospace';
                var routePath = '/observatory/chart/' + slugOrName;
                ctx.fillText(routePath, padX + brandW, footMid);

                var rightParts = ['Verified from my own Bitcoin node'];
                if (typeof meta.tipHeight === 'number' && meta.tipHeight > 0) {
                    rightParts.push('Tip #' + fmtTipCommas(meta.tipHeight));
                }
                if (meta.dateUtc) {
                    rightParts.push(String(meta.dateUtc) + ' UTC');
                }
                var rightText = rightParts.join('  ·  ');
                var rw = ctx.measureText(rightText).width;
                if (W - padX - rw > padX + brandW + ctx.measureText(routePath).width + 24) {
                    ctx.fillStyle = 'rgba(248,250,252,0.58)';
                    ctx.fillText(rightText, W - padX - rw, footMid);
                }

                triggerDownloadUrl(canvas.toDataURL('image/png'), filename);
            } catch (_) {
                triggerDownloadUrl(chartUrl, filename);
            }
        };
        img.src = chartUrl;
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

        var activeEl = null;
        var pinnedEl = null;
        var hideTimer = null;
        var hoveringTip = false;
        var lastTouchTs = 0;
        var lastShowTs = 0;
        var lastShowScrollY = 0;
        var touchStartX = 0;
        var touchStartY = 0;
        var touchMoved = false;
        var touchDownEl = null;
        var longPressTimer = null;
        var longPressTriggered = false;
        var suppressClickUntil = 0;

        function clearLongPress() {
            if (longPressTimer) {
                clearTimeout(longPressTimer);
                longPressTimer = null;
            }
        }

        function cancelHide() {
            if (hideTimer) {
                clearTimeout(hideTimer);
                hideTimer = null;
            }
        }

        function scheduleHide(ms) {
            cancelHide();
            hideTimer = setTimeout(function() {
                hideTimer = null;
                if (!hoveringTip) hide();
            }, ms);
        }

        function isInteractiveEl(el) {
            if (!el) return false;
            var tag = el.tagName;
            if (tag === 'BUTTON' || tag === 'A' || tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') {
                return true;
            }
            var role = el.getAttribute ? el.getAttribute('role') : null;
            return role === 'button' || role === 'link' || role === 'tab' || role === 'switch';
        }

        function isClickToggleTip(el) {
            return !!(el && el.hasAttribute && el.hasAttribute('data-tip-click'));
        }

        function isRecentTouch(e) {
            if (e && e.sourceCapabilities && e.sourceCapabilities.firesTouchEvents) return true;
            return lastTouchTs > 0 && (Date.now() - lastTouchTs) < 800;
        }

        function isKeyboardFocus(el) {
            if (!el || typeof el.matches !== 'function') return true;
            try { return el.matches(':focus-visible'); } catch (_) { return true; }
        }

        function safeTipHref(rawHref) {
            if (!rawHref || typeof rawHref !== 'string') return null;
            var h = rawHref.trim();
            if (h.length < 2 || h.charAt(0) !== '/' || h.charAt(1) === '/') return null;
            return h;
        }

        function renderTooltipText(raw, rawHref, rawLinkLabel) {
            tip.textContent = '';
            var blocks = String(raw).split('\n\n');
            if (blocks.length <= 1) {
                var single = document.createElement('div');
                single.className = 'btc-tip-body';
                single.textContent = raw;
                tip.appendChild(single);
            } else {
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
            var href = safeTipHref(rawHref);
            if (href) {
                var row = document.createElement('div');
                row.className = 'btc-tip-link-row';
                var a = document.createElement('a');
                a.className = 'btc-tip-link';
                a.setAttribute('href', href);
                a.textContent = (rawLinkLabel && rawLinkLabel.trim()) ? rawLinkLabel.trim() : 'Learn more \u2192';
                row.appendChild(a);
                tip.appendChild(row);
                tip.classList.add('interactive');
            } else {
                tip.classList.remove('interactive');
            }
        }

        function show(el) {
            var text = el.getAttribute('data-tip');
            if (!text) return;
            cancelHide();
            if (pinnedEl && pinnedEl !== el) pinnedEl = null;
            syncFullscreenOverlays();
            var href = el.getAttribute('data-tip-href') || '';
            var linkLabel = el.getAttribute('data-tip-link') || '';
            renderTooltipText(text, href, linkLabel);
            tip.dataset.rawTip = text + '\x00' + href + '\x00' + linkLabel;
            tip.classList.add('visible');
            activeEl = el;
            lastShowTs = Date.now();
            lastShowScrollY = typeof window.scrollY === 'number' ? window.scrollY : 0;
            position(el);
        }

        function hide() {
            cancelHide();
            hoveringTip = false;
            pinnedEl = null;
            tip.classList.remove('visible');
            tip.classList.remove('interactive');
            activeEl = null;
        }

        tip.addEventListener('mouseenter', function() {
            if (!tip.classList.contains('interactive')) return;
            hoveringTip = true;
            cancelHide();
        });

        tip.addEventListener('mouseleave', function() {
            hoveringTip = false;
            if (activeEl && pinnedEl !== activeEl) scheduleHide(160);
        });

        tip.addEventListener('click', function(e) {
            var t = e.target;
            if (t && t.nodeType === 3) t = t.parentElement;
            if (t && t.closest && t.closest('a.btc-tip-link')) {
                hide();
                if (!e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey && e.button === 0) {
                    if (typeof window.closeBlockDetail === 'function') window.closeBlockDetail();
                    if (typeof window.closeTxDetail === 'function') window.closeTxDetail();
                }
            }
        });

        function stickyTopClearance() {
            var nav = document.querySelector('header, nav');
            if (!nav) return 72;
            var r = nav.getBoundingClientRect();
            return r.bottom > 0 ? Math.max(72, Math.ceil(r.bottom) + 8) : 72;
        }

        function position(el) {
            if (!el || !el.isConnected) {
                hide();
                return;
            }
            if (window.innerWidth <= 640) {
                // Clear any desktop inline coordinates (e.g. after rotating
                // landscape -> portrait) so fixed mobile CSS positioning wins.
                tip.style.left = '';
                tip.style.top = '';
                tip.classList.remove('tip-below');
                return;
            }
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
        // Guard: e.target may be a Text node (common on iOS Safari) or SVG
        function findTip(e) {
            var t = e.target;
            if (t && t.nodeType === 3) t = t.parentElement;
            if (!t || !t.closest) return null;
            return t.closest('[data-tip]:not([data-tip=""])');
        }

        document.addEventListener('mouseenter', function(e) {
            if (isRecentTouch(e)) return;
            if (activeEl && !activeEl.isConnected) hide();
            var el = findTip(e);
            if (el) show(el);
        }, true);

        document.addEventListener('mouseleave', function(e) {
            if (isRecentTouch(e)) return;
            var el = findTip(e);
            if (el && el === activeEl) {
                if (pinnedEl === activeEl) return;
                if (tip.classList.contains('interactive')) {
                    scheduleHide(260);
                } else {
                    hide();
                }
            }
        }, true);

        document.addEventListener('pointermove', function(e) {
            if (e && e.pointerType === 'touch') return;
            if (!activeEl) return;
            if (!activeEl.isConnected) { hide(); return; }
            if (pinnedEl === activeEl) return;
            var t = e.target;
            if (t && t.nodeType === 3) t = t.parentElement;
            if (t && (t === tip || tip.contains(t))) {
                cancelHide();
                return;
            }
            if (t && t.closest && t.closest('[data-tip]:not([data-tip=""])') === activeEl) {
                cancelHide();
                return;
            }
            if (t && t.closest && !t.closest('[data-tip]:not([data-tip=""])')) {
                if (tip.classList.contains('interactive')) {
                    if (!hideTimer) scheduleHide(260);
                } else {
                    hide();
                }
            }
        }, { passive: true });

        document.addEventListener('focusin', function(e) {
            if (isRecentTouch(e)) return;
            var el = findTip(e);
            if (!el) return;
            if (isInteractiveEl(el) && !isClickToggleTip(el) && !isKeyboardFocus(el)) return;
            show(el);
        }, true);

        document.addEventListener('focusout', function(e) {
            if (isRecentTouch(e)) return;
            var el = findTip(e);
            if (el && el === activeEl) {
                if (pinnedEl === activeEl) return;
                var rel = e.relatedTarget;
                if (rel && (rel === tip || tip.contains(rel))) return;
                if (tip.classList.contains('interactive')) {
                    scheduleHide(160);
                } else {
                    hide();
                }
            }
        }, true);

        document.addEventListener('keydown', function(e) {
            if (e && e.key === 'Escape' && activeEl) hide();
        }, true);

        // Touch handling (always attached with capture: true so DevTools responsive
        // mode, hybrid devices, and child stopPropagation never break mobile tooltips):
        // - Stationary tap (<14px drift) on read-only badges or `data-tip-click` `?`
        //   buttons toggles the tooltip cleanly.
        // - Quick tap on other interactive buttons/links executes them with no toast.
        // - Deliberate long-press (~420ms hold) on interactive buttons/links (unless
        //   marked `data-tip-no-longpress`, e.g. hold-to-zoom buttons) shows their
        //   tooltip and suppresses the synthetic click + contextmenu on release.
        document.addEventListener('touchstart', function(e) {
            lastTouchTs = Date.now();
            clearLongPress();
            longPressTriggered = false;
            var rawT = e.target;
            if (rawT && rawT.nodeType === 3) rawT = rawT.parentElement;
            if (rawT && (rawT === tip || tip.contains(rawT))) {
                touchDownEl = null;
                return;
            }
            if (e.touches && e.touches.length === 1) {
                touchStartX = e.touches[0].clientX;
                touchStartY = e.touches[0].clientY;
                touchMoved = false;
                touchDownEl = findTip(e);
                if (touchDownEl && isInteractiveEl(touchDownEl)
                    && !isClickToggleTip(touchDownEl)
                    && !touchDownEl.hasAttribute('data-tip-no-longpress')) {
                    var lpEl = touchDownEl;
                    longPressTimer = setTimeout(function() {
                        longPressTimer = null;
                        if (touchMoved || touchDownEl !== lpEl) return;
                        longPressTriggered = true;
                        suppressClickUntil = Date.now() + 700;
                        show(lpEl);
                    }, 420);
                }
            } else {
                touchMoved = true;
                touchDownEl = null;
            }
            if (activeEl && touchDownEl !== activeEl) {
                hide();
            }
        }, { passive: true, capture: true });

        document.addEventListener('touchmove', function(e) {
            lastTouchTs = Date.now();
            if (e.touches && e.touches.length === 1) {
                if (Math.abs(e.touches[0].clientX - touchStartX) > 14
                    || Math.abs(e.touches[0].clientY - touchStartY) > 14) {
                    clearLongPress();
                    touchMoved = true;
                    touchDownEl = null;
                    if (activeEl) hide();
                }
            } else {
                clearLongPress();
                touchMoved = true;
                touchDownEl = null;
                if (activeEl) hide();
            }
        }, { passive: true, capture: true });

        document.addEventListener('touchend', function(e) {
            lastTouchTs = Date.now();
            clearLongPress();
            var el = touchDownEl;
            var moved = touchMoved;
            var wasLongPress = longPressTriggered;
            touchDownEl = null;
            touchMoved = false;
            longPressTriggered = false;
            if (wasLongPress) return;
            if (moved || !el || !e.changedTouches || e.changedTouches.length !== 1) return;
            var dx = Math.abs(e.changedTouches[0].clientX - touchStartX);
            var dy = Math.abs(e.changedTouches[0].clientY - touchStartY);
            if (dx > 14 || dy > 14) return;
            if (isInteractiveEl(el) && !isClickToggleTip(el)) {
                hide();
                return;
            }
            if (isClickToggleTip(el)) {
                suppressClickUntil = Date.now() + 400;
            }
            if (activeEl === el) { hide(); return; }
            show(el);
        }, { passive: true, capture: true });

        document.addEventListener('touchcancel', function() {
            lastTouchTs = Date.now();
            clearLongPress();
            touchDownEl = null;
            touchMoved = true;
            longPressTriggered = false;
            if (activeEl) hide();
        }, { passive: true, capture: true });

        // Suppress mobile native contextmenu right after a long-press tooltip preview
        document.addEventListener('contextmenu', function(e) {
            if (longPressTriggered || (suppressClickUntil > 0 && Date.now() < suppressClickUntil)) {
                e.preventDefault();
            }
        }, true);

        // After any click: block synthetic click following a mobile long-press
        // or `?` toggle tap, toggle desktop `?` buttons cleanly, hide if
        // clicking outside an open interactive tooltip, or refresh dynamic text.
        document.addEventListener('click', function(e) {
            if (suppressClickUntil > 0 && Date.now() < suppressClickUntil) {
                suppressClickUntil = 0;
                e.preventDefault();
                e.stopPropagation();
                return;
            }
            var rawT = e.target;
            if (rawT && rawT.nodeType === 3) rawT = rawT.parentElement;
            if (rawT && (rawT === tip || tip.contains(rawT))) {
                return;
            }
            var clickedTipEl = findTip(e);
            if (clickedTipEl && isClickToggleTip(clickedTipEl)) {
                e.preventDefault();
                e.stopPropagation();
                if (pinnedEl === clickedTipEl && activeEl === clickedTipEl && tip.classList.contains('visible')) {
                    hide();
                } else {
                    show(clickedTipEl);
                    pinnedEl = clickedTipEl;
                }
                return;
            }
            if (!activeEl) return;
            if (isRecentTouch(e) && isInteractiveEl(activeEl)) {
                hide();
                return;
            }
            if (clickedTipEl !== activeEl) {
                hide();
                return;
            }
            setTimeout(function() {
                if (!activeEl) return;
                if (!activeEl.isConnected) { hide(); return; }
                var nextText = activeEl.getAttribute('data-tip');
                if (!nextText) { hide(); return; }
                var nextHref = activeEl.getAttribute('data-tip-href') || '';
                var nextLink = activeEl.getAttribute('data-tip-link') || '';
                var key = nextText + '\x00' + nextHref + '\x00' + nextLink;
                if (tip.dataset.rawTip !== key) {
                    renderTooltipText(nextText, nextHref, nextLink);
                    tip.dataset.rawTip = key;
                    position(activeEl);
                }
            }, 0);
        }, true);

        // Reposition or hide on any scroll (capture: true catches inner scrollable panels).
        // Ignore tiny <180ms rubber-band micro-scrolls right after opening a tap tooltip.
        document.addEventListener('scroll', function() {
            if (!activeEl) return;
            if (window.innerWidth <= 640 || (lastTouchTs > 0 && (Date.now() - lastTouchTs) < 1000)) {
                var curScrollY = typeof window.scrollY === 'number' ? window.scrollY : 0;
                if ((Date.now() - lastShowTs) < 180 && Math.abs(curScrollY - lastShowScrollY) < 8) {
                    return;
                }
                hide();
                return;
            }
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
