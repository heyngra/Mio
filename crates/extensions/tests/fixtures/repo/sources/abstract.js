export default class AbstractSource {
  single() { throw new Error("Source doesn't implement single") }
  batch() { throw new Error("Source doesn't implement batch") }
  movie() { throw new Error("Source doesn't implement movie") }
  validate() { throw new Error("Source doesn't implement validate") }
}
