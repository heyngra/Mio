import AbstractSource from './abstract.js'

export default new class FixtureSearch extends AbstractSource {
  async #search (title) {
    const res = await fetch(`${this.settings.api}/search?q=${encodeURIComponent(title)}`, {
      headers: { 'X-Token': this.settings.token ?? '' }
    })
    if (!res.ok) throw new Error(`search answered ${res.status}`)
    return res.json()
  }

  #map (row, type) {
    return {
      title: row.name,
      link: row.magnet,
      hash: row.hash,
      seeders: row.seeders,
      leechers: row.leechers,
      downloads: row.downloads ?? 0,
      size: row.size,
      date: new Date(row.date),
      accuracy: row.trusted ? 'medium' : 'low',
      type
    }
  }

  async single ({ titles, episode, resolution }) {
    const rows = await this.#search(titles[0])
    const parsed = await this.anitomyscript(rows.map(r => r.name))
    return rows
      .filter((row, i) => Number(parsed[i].episode_number) === episode)
      .filter(row => !this.settings.trusted || row.trusted)
      .map(row => this.#map(row))
  }

  async batch ({ titles }) {
    const rows = await this.#search(titles[0] + ' batch')
    return rows.filter(row => /batch/i.test(row.name)).map(row => this.#map(row, 'batch'))
  }

  async movie ({ titles }) {
    return this.#search(titles[0]).then(rows => rows.map(row => this.#map(row)))
  }

  async validate () {
    return (await fetch(`${this.settings.api}/search?q=ping`)).ok
  }
}()
