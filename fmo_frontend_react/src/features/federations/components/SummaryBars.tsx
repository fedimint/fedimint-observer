/** One bar per value in equal columns, the last one highlighted */
export function SummaryBars({ values, className }: { values: number[]; className: string }) {
  const max = Math.max(0, ...values);
  if (max === 0) return null;

  return (
    <span aria-hidden="true" className={`${className} flex items-end`}>
      {values.map((value, index) => (
        <span key={index} className="flex h-full min-w-0 flex-1 items-end justify-center">
          <span
            className={`w-3/5 max-w-3 rounded-t-sm ${index === values.length - 1 ? 'bg-accent' : 'bg-accent/45'}`}
            style={{ height: value > 0 ? `${Math.max(4, value / max * 100)}%` : '1px' }}
          />
        </span>
      ))}
    </span>
  );
}
