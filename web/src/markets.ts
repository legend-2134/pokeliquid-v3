// Production 30-day-sunset Solana Mainnet vAMM Pokémon TCG markets (Card Shop catalog).
import { hexDecode } from "./solana";

export interface MarketPreset {
  symbol: string;
  shortCode: string;
  name: string;
  subtitle: string;
  category: "index" | "sealed" | "single";
  badge: string;
  image: string;
  maxLev: number;
  depthUsd: string;
  marketId: Uint8Array;
}

const RAW_MARKETS: Array<{
  symbol: string;
  shortCode: string;
  name: string;
  subtitle: string;
  category: "index" | "sealed" | "single";
  badge: string;
  image: string;
  maxLev: number;
  depthUsd: string;
  marketIdHex: string;
}> = [
  {
    symbol: "POKE-TOP8",
    shortCode: "INDEX",
    name: "Modern Grails Top-8",
    subtitle: "Trimmed-Mean Basket · 5×",
    category: "index",
    badge: "INDEX",
    image: "/poke-top8.svg",
    maxLev: 5,
    depthUsd: "$250k",
    marketIdHex: "548a2bca0f454c791b7aca672477ed1b934be70accd388ae7112fe9ed5a0ca6d",
  },
  {
    symbol: "ES-BOX",
    shortCode: "SEALED",
    name: "Evolving Skies Box",
    subtitle: "Booster Box · 5×",
    category: "sealed",
    badge: "SEALED",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/242436.jpg",
    maxLev: 5,
    depthUsd: "$100k",
    marketIdHex: "157113922858b602684482a075d98bcf63215ab8ab5d374ace085310d0e7c438",
  },
  {
    symbol: "151-BNDL",
    shortCode: "SEALED",
    name: "SV151 Booster Bundle",
    subtitle: "Scarlet & Violet 151 · 5×",
    category: "sealed",
    badge: "SEALED",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/502000.jpg",
    maxLev: 5,
    depthUsd: "$100k",
    marketIdHex: "6dbcc00caac5b348b26b56efdbbad206afdde04d10142675b9efd8d495220178",
  },
  {
    symbol: "PE-ETB",
    shortCode: "SEALED",
    name: "Prismatic Evolutions ETB",
    subtitle: "Elite Trainer Box · 5×",
    category: "sealed",
    badge: "SEALED",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/593355.jpg",
    maxLev: 5,
    depthUsd: "$100k",
    marketIdHex: "922e61d69f8690527e2855de46f382ff224ee9206cd20ecc169bcd1b5ce45335",
  },
  {
    symbol: "ZARD-151",
    shortCode: "SV151",
    name: "Charizard ex #199",
    subtitle: "Scarlet & Violet 151 · 3×",
    category: "single",
    badge: "SIR 3×",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/517045.jpg",
    maxLev: 3,
    depthUsd: "$50k",
    marketIdHex: "976388034456c0eece035a18989de5927c875aa1dec1b5555c59b95ab01a9fe3",
  },
  {
    symbol: "MOONBREON",
    shortCode: "EVS",
    name: "Umbreon VMAX #215",
    subtitle: "Evolving Skies Alt Art · 3×",
    category: "single",
    badge: "ALT 3×",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/246723.jpg",
    maxLev: 3,
    depthUsd: "$50k",
    marketIdHex: "bf2dc64f712c04ca5bb4746c858cd063bfdf61d9118cfaaa5bb213c27ee8f8e2",
  },
  {
    symbol: "GREN-CR",
    shortCode: "CR",
    name: "Greninja ex SIR",
    subtitle: "Crimson Chase · 3×",
    category: "single",
    badge: "SIR 3×",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/693517.jpg",
    maxLev: 3,
    depthUsd: "$50k",
    marketIdHex: "03e176670ca4d3665a25726b6be39e0afc5f16152eb2a7e4cf8d282bea9fa1d1",
  },
  {
    symbol: "ZARD-PFL",
    shortCode: "PFL",
    name: "Mega Charizard X ex",
    subtitle: "SIR Chase · 3×",
    category: "single",
    badge: "SIR 3×",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/662184.jpg",
    maxLev: 3,
    depthUsd: "$50k",
    marketIdHex: "2a097cb1e7c27675788c03525890ac400695035d92e7c17607121c0fedee7f03",
  },
  {
    symbol: "GENG-AH",
    shortCode: "AH",
    name: "Mega Gengar ex SIR",
    subtitle: "Ascended Heroes · 3×",
    category: "single",
    badge: "SIR 3×",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/676096.jpg",
    maxLev: 3,
    depthUsd: "$50k",
    marketIdHex: "1d34b8dec122fd89733bc2cd0106d0ba8dd0f62963ab56c13186b9a259934a47",
  },
  {
    symbol: "UMBR-PE",
    shortCode: "PRE",
    name: "Umbreon ex #161",
    subtitle: "Prismatic Evolutions · 3×",
    category: "single",
    badge: "SIR 3×",
    image: "https://product-images.tcgplayer.com/fit-in/400x400/610516.jpg",
    maxLev: 3,
    depthUsd: "$50k",
    marketIdHex: "ae46e6f8f71edc30b8049e465ab31c13a29fd67ca0db365974b3fe6f4a45576b",
  },
];

export const MARKET_PRESETS: MarketPreset[] = RAW_MARKETS.map((m) => ({
  symbol: m.symbol,
  shortCode: m.shortCode,
  name: m.name,
  subtitle: m.subtitle,
  category: m.category,
  badge: m.badge,
  image: m.image,
  maxLev: m.maxLev,
  depthUsd: m.depthUsd,
  marketId: hexDecode(m.marketIdHex),
}));
