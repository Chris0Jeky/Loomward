const search = () => {
  const at = location.hash.indexOf('?');
  return at < 0 ? '' : location.hash.slice(at + 1);
};
const parse = () => /^#\/([a-z0-9-]+)/.exec(location.hash)?.[1] ?? '';

/** Hash route: `#/<view-directory-name>`. */
class Route {
  name = $state(parse());
  search = $state(search());
  /** Counts what was opened on purpose: the same address opened again is a new wish, and changes nothing else here. */
  opened = $state(0);
  constructor() {
    window.addEventListener('hashchange', () => this.read());
  }
  private read(): void {
    this.name = parse();
    this.search = search();
  }
  open(href: string): void {
    location.hash = href;
    this.read(); // the event comes later, and not at all for the address that is there already
    this.opened++;
  }
  go(name: string): void {
    location.hash = `#/${name}`;
  }
}

export const route = new Route();
