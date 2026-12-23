import { termOf, type HelpTopic } from './topic.ts';

export const PUBLIC_FEDERATION_SCOPE = 'Statistics cover only public federations listed on this Observer.';
export const CUSTODY_SCOPE = 'BTC reported by active public federations on this Observer. Offline and shut-down federations are left out, so this can drop without any BTC moving.';
export const SESSION_SPAN_NOTE = 'Estimated times of the first and last sessions this observer recorded, not announced start or shutdown dates';

const federations: HelpTopic = {
  title: 'Public Federations',
  body: [
    PUBLIC_FEDERATION_SCOPE,
    'A federation is active while enough of its guardians answer the observer for consensus, and offline when fewer do. Shut-down federations are counted in neither.',
  ],
};

const custody: HelpTopic = {
  title: 'BTC Custodied',
  body: [
    CUSTODY_SCOPE,
    'The line shows the last seven days, one point per UTC day. The percentage compares two days a week apart on which every active federation reported.',
  ],
};

const weeklyVolume: HelpTopic = {
  title: 'Weekly Volume',
  body: [
    'Value moved by transactions in public federations over the last seven days, with the number of transactions below it.',
    'The line is the rolling seven-day volume, and the percentage compares it with a week earlier. One payment can cause several Fedimint transactions, so these count federation activity, not payments.',
  ],
};

const lifetimeVolume: HelpTopic = {
  title: 'Lifetime Volume',
  body: [
    'Value moved by every transaction this Observer has recorded in public federations, with the number of transactions below it.',
    'The bars show the last 12 completed UTC months, and the percentage compares the two latest.',
  ],
};

const totalAssets: HelpTopic = {
  title: 'Total assets',
  body: [
    'BTC the federation holds on-chain for its users, as this Observer records it.',
    'A federation reads "Awaiting balance" until the observer has read its wallet.',
  ],
};

const activity: HelpTopic = {
  title: 'Activity, last 7 days',
  body: [
    'One pair of bars per UTC day, with today on the right.',
    'Every federation in the list is drawn to the same scale, so taller bars mean a busier federation.',
  ],
  terms: [
    { term: 'Transactions', text: 'How many transactions the federation processed that day.', swatch: 'transactions' },
    { term: 'Volume', text: 'The value those transactions moved.', swatch: 'volume' },
  ],
};

const name: HelpTopic = {
  title: 'Name',
  body: ['The name the federation gives itself, with a badge when its state needs a second look.'],
  terms: [
    { term: 'Warning icon', text: 'Some guardians, or too many for consensus, are not answering the observer.' },
    { term: 'Migrating', text: 'The federation announced a successor and a date after which it shuts down.' },
    { term: 'Shuts down', text: 'The federation announced an expiry date.' },
    { term: 'Presumed shut down', text: 'The federation is offline and no guardian has answered for at least 30 days, and the observer polled it in at least 90% of the full hours of the last 30 days, however long the silence. Silence alone is not enough: the observer may have been down. It is then listed as shut down.' },
  ],
};

const sessionDates: HelpTopic = {
  title: 'Observed session dates',
  body: [`${SESSION_SPAN_NOTE}.`],
};

const list: HelpTopic = {
  title: 'Reading the list',
  body: ['One row per federation. Select a row for its guardians, gateways and activity.'],
  terms: [
    termOf(name),
    termOf(totalAssets),
    { term: 'Transactions', text: 'Blue bars: transactions per UTC day over the last seven days, today on the right.', swatch: 'transactions' },
    { term: 'Volume', text: 'Green bars: the value those transactions moved. All rows share one scale.', swatch: 'volume' },
  ],
};

export const HOME_HELP = { federations, custody, weeklyVolume, lifetimeVolume, totalAssets, activity, name, sessionDates, list };
