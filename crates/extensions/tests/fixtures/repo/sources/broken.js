export default {
  async single () { throw new Error('the site is down') },
  async validate () { return false }
}
