import { feedLine } from "./line";

export default {
  async fetch() {
    return new Response(feedLine("Dune", 1000));
  },
  async scheduled() {
    console.log(feedLine("Dune", 1000));
  },
};
