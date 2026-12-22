import type { TimedLine } from './engine';

/** Small, word-timed sample arranged to exercise the lyrics renderer paths. */
export const DEMO_LYRICS: TimedLine[] = [
  {
    id: '01',
    startMs: 500,
    endMs: 3_450,
    text: 'A quiet road beneath the evening sky',
    words: [
      { text: 'A ', startMs: 550, endMs: 760 },
      { text: 'quiet ', startMs: 780, endMs: 1_180 },
      { text: 'road ', startMs: 1_200, endMs: 1_570 },
      { text: 'beneath ', startMs: 1_590, endMs: 2_030 },
      { text: 'the ', startMs: 2_060, endMs: 2_270 },
      { text: 'evening ', startMs: 2_300, endMs: 2_810 },
      { text: 'sky', startMs: 2_850, endMs: 3_320 },
    ],
    secondary: [
      {
        id: '01-backing',
        text: 'Ah, ah',
        startMs: 1_850,
        endMs: 2_700,
        words: [
          { text: 'Ah, ', startMs: 1_850, endMs: 2_200 },
          { text: 'ah', startMs: 2_250, endMs: 2_700 },
        ],
        voice: 'backing',
      },
    ],
  },
  {
    id: '02',
    startMs: 3_900,
    endMs: 6_600,
    text: 'The city lights begin to shine',
    words: [
      { text: 'The ', startMs: 3_900, endMs: 4_160 },
      { text: 'city ', startMs: 4_180, endMs: 4_560 },
      { text: 'lights ', startMs: 4_600, endMs: 5_050 },
      { text: 'begin ', startMs: 5_100, endMs: 5_570 },
      { text: 'to ', startMs: 5_610, endMs: 5_850 },
      { text: 'shine', startMs: 5_900, endMs: 6_520 },
    ],
  },
  {
    id: '03',
    startMs: 7_100,
    endMs: 9_800,
    text: 'Each passing moment finds its place',
    words: [
      { text: 'Each ', startMs: 7_100, endMs: 7_420 },
      { text: 'passing ', startMs: 7_450, endMs: 7_950 },
      { text: 'moment ', startMs: 8_000, endMs: 8_520 },
      { text: 'finds ', startMs: 8_560, endMs: 9_000 },
      { text: 'its ', startMs: 9_030, endMs: 9_320 },
      { text: 'place', startMs: 9_360, endMs: 9_750 },
    ],
  },
  {
    id: '04',
    startMs: 10_300,
    endMs: 12_800,
    text: 'And every word arrives in time',
    words: [
      { text: 'And ', startMs: 10_300, endMs: 10_620 },
      { text: 'every ', startMs: 10_650, endMs: 11_100 },
      { text: 'word ', startMs: 11_150, endMs: 11_500 },
      { text: 'arrives ', startMs: 11_540, endMs: 12_000 },
      { text: 'in ', startMs: 12_040, endMs: 12_240 },
      { text: 'time', startMs: 12_280, endMs: 12_760 },
    ],
  },
  {
    id: '05',
    startMs: 13_300,
    endMs: 16_000,
    text: 'The melody keeps pulling us ahead',
    words: [
      { text: 'The ', startMs: 13_300, endMs: 13_540 },
      { text: 'melody ', startMs: 13_570, endMs: 14_080 },
      { text: 'keeps ', startMs: 14_120, endMs: 14_530 },
      { text: 'pulling ', startMs: 14_570, endMs: 15_050 },
      { text: 'us ', startMs: 15_100, endMs: 15_350 },
      { text: 'ahead', startMs: 15_400, endMs: 15_950 },
    ],
  },
  {
    id: '06',
    startMs: 16_500,
    endMs: 19_000,
    text: 'Then leaves a little room to breathe',
    words: [
      { text: 'Then ', startMs: 16_500, endMs: 16_850 },
      { text: 'leaves ', startMs: 16_900, endMs: 17_300 },
      { text: 'a ', startMs: 17_350, endMs: 17_500 },
      { text: 'little ', startMs: 17_530, endMs: 17_950 },
      { text: 'room ', startMs: 18_000, endMs: 18_350 },
      { text: 'to ', startMs: 18_390, endMs: 18_600 },
      { text: 'breathe', startMs: 18_650, endMs: 18_980 },
    ],
  },
  {
    id: '07',
    startMs: 19_500,
    endMs: 22_400,
    text: 'A thousand colors cross the dark',
    words: [
      { text: 'A ', startMs: 19_500, endMs: 19_700 },
      { text: 'thousand ', startMs: 19_730, endMs: 20_260 },
      { text: 'colors ', startMs: 20_300, endMs: 20_770 },
      { text: 'cross ', startMs: 20_820, endMs: 21_230 },
      { text: 'the ', startMs: 21_260, endMs: 21_510 },
      { text: 'dark', startMs: 21_560, endMs: 22_300 },
    ],
  },
  {
    id: '08',
    startMs: 22_900,
    endMs: 25_200,
    text: 'And settle softly underneath',
    words: [
      { text: 'And ', startMs: 22_900, endMs: 23_220 },
      { text: 'settle ', startMs: 23_250, endMs: 23_700 },
      { text: 'softly ', startMs: 23_750, endMs: 24_240 },
      { text: 'underneath', startMs: 24_300, endMs: 25_150 },
    ],
  },
  // This timed line has no word stamps, so it exercises the line-wave fallback.
  {
    id: '09',
    startMs: 25_700,
    endMs: 28_400,
    text: 'The final note is almost here',
  },
  {
    id: '10',
    startMs: 34_100,
    endMs: 37_100,
    text: 'The quiet road keeps shining on',
    words: [
      { text: 'The ', startMs: 34_100, endMs: 34_360 },
      { text: 'quiet ', startMs: 34_400, endMs: 34_850 },
      { text: 'road ', startMs: 34_900, endMs: 35_280 },
      { text: 'keeps ', startMs: 35_320, endMs: 35_720 },
      { text: 'shining ', startMs: 35_760, endMs: 36_350 },
      { text: 'on', startMs: 36_420, endMs: 37_050 },
    ],
  },
];

export const DEMO_DURATION_MS = 38_500;
