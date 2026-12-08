import { Area, AreaChart, ResponsiveContainer, Tooltip, YAxis } from "recharts";
import { useTrafficStore } from "../../hooks/useTrafficStream";
import { formatSpeed } from "../../services/utils";

function formatYAxis(value: number): string {
  if (value === 0) return "0";
  if (value >= 1024 * 1024) return `${(value / 1024 / 1024).toFixed(0)}M`;
  if (value >= 1024) return `${(value / 1024).toFixed(0)}K`;
  return `${value}`;
}

// 两条线的颜色来自 winui-tokens.css 的 --wb-chart-*，深浅主题各一套。
// 不把 var() 写进 SVG 展示属性（stroke="…"，各引擎支持不一），线用 currentColor、
// 从外层 <g> 的 CSS color 继承；渐变的 stop 走 style。
const SERIES = [
  {
    key: "dl",
    label: "Download",
    dot: "bg-(--wb-chart-download)",
    text: "text-(--wb-chart-download)",
    color: "var(--wb-chart-download)",
    fillOpacity: 0.15,
  },
  {
    key: "ul",
    label: "Upload",
    dot: "bg-(--wb-chart-upload)",
    text: "text-(--wb-chart-upload)",
    color: "var(--wb-chart-upload)",
    fillOpacity: 0.08,
  },
] as const;

interface CustomTooltipProps {
  active?: boolean;
  payload?: Array<{
    value: number;
  }>;
}

const CustomTooltip = ({ active, payload }: CustomTooltipProps) => {
  if (active && payload && payload.length) {
    return (
      <div className="bg-(--wb-surface-flyout) border border-(--wb-border-default) rounded-(--wb-radius-md) p-2 text-xs flex flex-col gap-1">
        {SERIES.map((series, i) => (
          <div key={series.key} className="flex items-center gap-2">
            <span className={`w-2 h-2 rounded-full ${series.dot}`} />
            <span className="text-(--wb-text-secondary)">{series.label}:</span>
            <span className="font-medium text-(--wb-text-primary)">
              {formatSpeed(payload[i]?.value ?? 0)}
            </span>
          </div>
        ))}
      </div>
    );
  }
  return null;
};

export default function TrafficChart() {
  // Read history directly from the global store.
  // This preserves data when switching pages, but clears it on tray minimize (due to stopTrafficStream(true)).
  const history = useTrafficStore((s) => s.history);

  return (
    <>
      <div className="flex items-center gap-4 mb-2">
        <span className="text-xs text-(--wb-text-secondary)">
          Traffic (last 1m)
        </span>
        {/* 图例：两条线不能只靠颜色区分。 */}
        <div className="flex items-center gap-3 ml-auto">
          {SERIES.map((series) => (
            <span
              key={series.key}
              className="flex items-center gap-1.5 text-xs text-(--wb-text-secondary)"
            >
              <span className={`w-2 h-2 rounded-full ${series.dot}`} />
              {series.label}
            </span>
          ))}
        </div>
      </div>
      <ResponsiveContainer width="100%" height={80}>
        <AreaChart
          data={history}
          margin={{ top: 4, right: 0, left: 0, bottom: 0 }}
        >
          <defs>
            {SERIES.map((series) => (
              <linearGradient
                key={series.key}
                id={`${series.key}Grad`}
                x1="0"
                y1="0"
                x2="0"
                y2="1"
              >
                <stop
                  offset="5%"
                  style={{
                    stopColor: series.color,
                    stopOpacity: series.fillOpacity,
                  }}
                />
                <stop
                  offset="95%"
                  style={{ stopColor: series.color, stopOpacity: 0 }}
                />
              </linearGradient>
            ))}
          </defs>
          <YAxis hide domain={[0, "auto"]} tickFormatter={formatYAxis} />
          <Tooltip
            content={<CustomTooltip />}
            cursor={{
              stroke: "var(--wb-border-subtle)",
              strokeWidth: 1,
              strokeDasharray: "4 4",
            }}
          />
          {SERIES.map((series) => (
            <Area
              key={series.key}
              type="monotone"
              dataKey={series.key}
              className={series.text}
              stroke="currentColor"
              strokeWidth={2}
              fill={`url(#${series.key}Grad)`}
              dot={false}
              activeDot={{ r: 4, fill: "currentColor", strokeWidth: 0 }}
              isAnimationActive={false}
            />
          ))}
        </AreaChart>
      </ResponsiveContainer>
    </>
  );
}
