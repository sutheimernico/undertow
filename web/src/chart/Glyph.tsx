import type { Item } from './layout';

/** Joins as Venn diagrams: the filled part is what stays in the result. */
function Venn({ title }: { title: string }) {
  const left = title === 'Left Join' || title === 'Full Join' || title === 'Kommt nicht vor';
  const right = title === 'Right Join' || title === 'Full Join';
  return (
    <>
      {left && <circle className="fill" cx="15" cy="20" r="7" />}
      {right && <circle className="fill" cx="25" cy="20" r="7" />}
      <path className={title === 'Kommt nicht vor' ? 'hole' : 'fill'} d="M20 15.100a7 7 0 0 1 0 9.800 7 7 0 0 1 0-9.800Z" />
      <circle cx="15" cy="20" r="7" />
      <circle cx="25" cy="20" r="7" />
    </>
  );
}

export function Glyph({ item }: { item: Item }) {
  if (item.size === 'minor') {
    return (
      <svg className="glyph" viewBox="0 0 40 40" aria-hidden="true">
        <circle className="body" cx="20" cy="20" r="4" />
      </svg>
    );
  }
  if (item.size === 'index') {
    return (
      <svg className="glyph" viewBox="0 0 40 40" aria-hidden="true">
        <path className="body" d="m20 11.500 8.500 8.500-8.500 8.500-8.500-8.500Z" />
        <path d="M16.600 18.200h6.800M16.600 21.800h6.800" />
      </svg>
    );
  }
  const kind = item.node?.kind;
  return (
    <svg className="glyph" viewBox="0 0 40 40" aria-hidden="true">
      <circle className="body" cx="20" cy="20" r="18" />
      {kind === 'join' && <Venn title={item.text.title} />}
      {(kind === 'map' || kind === 'filter') && <path d="M12 13.500h16l-6.200 7.500v6.500l-3.600-2V21Z" />}
      {kind === 'aggregate' && <path d="M25.500 15v-2.200h-11l6 7.200-6 7.200h11V25" />}
      {kind === 'topk' && <path d="M12.500 14h15M12.500 18h11M12.500 22h7.500M12.500 26h4.500" />}
      {kind === 'window' && <path d="M12.500 27v-4M17.500 27v-6.500M22.500 27v-9.500M27.500 27V13.500M11 30h18" />}
      {kind === 'distinct' && <path d="M13 17.500h14M13 22.500h14M23.500 12.500l-7 15" />}
      {kind === 'union' && <path d="M14 13v8a6 6 0 0 0 12 0v-8" />}
      {kind === 'set' && <path d="M27 14h-7a6 6 0 0 0 0 12h7M15 20h12" />}
      {kind === 'output' && <path d="M12.500 13.500h15v13h-15ZM12.500 18h15M19 18v8.500" />}
    </svg>
  );
}
