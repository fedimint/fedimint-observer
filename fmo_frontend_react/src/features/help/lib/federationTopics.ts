import { DOCS, type HelpTopic } from './topic.ts';

export const FEDERATION_HEALTH = {
  online: 'More guardians answer the observer than consensus needs',
  degraded: 'Exactly as many guardians answer the observer as consensus needs',
  offline: 'Fewer guardians answer the observer than consensus needs',
} as const;

const status: HelpTopic = {
  title: 'Federation status',
  body: [
    'A federation is run by a group of guardians and keeps working while a set number of them, the consensus threshold, agree. The status compares that threshold with the guardians that answered the observer in the last 5 minutes.',
    'It is the observer\'s view from its own polls, not proof that the federation is up or down.',
  ],
  terms: [
    { term: 'Online', text: `${FEDERATION_HEALTH.online}.`, swatch: 'ok' },
    { term: 'Degraded', text: `${FEDERATION_HEALTH.degraded}.`, swatch: 'minor' },
    { term: 'Offline', text: `${FEDERATION_HEALTH.offline}.`, swatch: 'down' },
    { term: 'Network', text: 'The Bitcoin network the federation runs on.' },
    { term: 'Federation ID', text: 'A unique identifier derived from the federation\'s configuration. Names can repeat; the ID cannot.' },
  ],
  link: DOCS.federations,
};

const infrastructure: HelpTopic = {
  title: 'Infrastructure health',
  body: [
    'How the federation\'s guardians are doing right now. The observer asks every guardian for its status once a minute and shows what came back.',
    '"Live" means the latest result is less than three minutes old; "Stale" means it is older and may not show current problems.',
  ],
};

const reachable: HelpTopic = {
  title: 'Reachable',
  body: ['Guardians that answered the observer\'s status request in the last 5 minutes, out of all guardians in the federation\'s config.'],
};

const threshold: HelpTopic = {
  title: 'Reachability vs threshold',
  body: [
    'Guardians answering the observer against the consensus threshold: the number of guardians that must agree for the federation to process transactions.',
    'Spare is how many more can stop answering before the threshold is missed. This is the observer\'s view only, not proof the federation is up or down.',
  ],
  link: DOCS.federations,
};

const manifold: HelpTopic = {
  title: 'Manifold Guardian assignments',
  body: [
    'Which Manifold Guardian identity runs each guardian, from signed assignments the federation publishes in its consensus metadata.',
    'One identity can run several guardians, and one operator several identities.',
  ],
};

const lastAnswer: HelpTopic = {
  title: 'Last answer',
  body: ['The latest status request any guardian answered. The observer polls every guardian once a minute.'],
};

const attention: HelpTopic = {
  title: 'Attention',
  body: [
    'What the observer thinks needs a look right now, most severe first: guardians that do not answer, trail the others in sessions or Bitcoin block height, announced a shutdown, or are reported as disconnected by their peers.',
    'Select a message about one guardian to open its details.',
  ],
};

const availability: HelpTopic = {
  title: 'Guardian availability',
  body: [
    'Share of the observer\'s status polls each guardian answered. Each block is one period of the selected range, oldest on the left; the percentage on the right covers the whole range.',
    'Offline means the guardian did not answer the observer; it is not by itself a federation failure.',
  ],
  terms: [
    { term: '≥ 98%', text: 'Answered nearly every poll.', swatch: 'ok' },
    { term: '90–98%', text: 'Missed some polls.', swatch: 'minor' },
    { term: 'Below 90%', text: 'Missed many polls.', swatch: 'major' },
    { term: 'Offline', text: 'Answered no poll in that period.', swatch: 'down' },
    { term: 'Not polled', text: 'The observer has no polls for that period.', swatch: 'none' },
  ],
};

const modules: HelpTopic = {
  title: 'Modules',
  body: [
    'The Fedimint modules this federation runs, by kind: mint issues ecash, wallet holds the on-chain bitcoin and ln connects to Lightning; a v2 suffix marks the newer version of a module.',
    'The tabs above depend on them: a federation without a Lightning module has no gateways tab.',
  ],
  link: DOCS.federations,
};

const confirmations: HelpTopic = {
  title: 'Confirmations required',
  body: ['Bitcoin confirmations an on-chain deposit needs before the federation credits it. "N/A" means the federation\'s config does not state it.'],
};

const invite: HelpTopic = {
  title: 'Invite link',
  body: [
    'Scan the code or copy the invite into a Fedimint wallet to join this federation.',
    'The invite is hidden while no guardian can be reached or the federation has announced a shutdown, because joining would fail.',
  ],
  link: DOCS.wallets,
};

const reachability: HelpTopic = {
  title: 'Historical reachability',
  body: [
    'Guardians answering the observer\'s polls, averaged per period, against the consensus threshold.',
    'While the line stays above the threshold, enough guardians were answering for the federation to process transactions.',
  ],
};

const offlinePeriods: HelpTopic = {
  title: 'Offline periods',
  body: [
    'Stretches in which a guardian answered none of the observer\'s polls: at least 2 hours in the 24-hour range, 8 hours in the 7-day range and a day in the 30-day range.',
    'An ongoing period has no end yet.',
  ],
};

const latency: HelpTopic = {
  title: 'Latency over time',
  body: [
    'Mean response time of one guardian\'s status answers per period, measured from the observer.',
    'It includes the network path between the observer and the guardian, so a slow figure is not always the guardian\'s fault.',
  ],
};

const activityTotal: HelpTopic = {
  title: 'Total volume and transactions',
  body: [
    'Volume is the value moved by every transaction the observer has recorded for this federation; switch the metric to see how many transactions there were.',
    'Some payments, like Lightning payments, cause more than one Fedimint transaction, so this counts federation activity, not payments.',
  ],
};

const activityChart: HelpTopic = {
  title: 'Daily activity',
  body: ['One point per UTC day: the value moved that day, or the number of transactions.'],
  terms: [
    { term: 'Moving average', text: 'Adds a line that averages the last 7 or 30 days.' },
    { term: 'Log scale', text: 'For transactions: a base-10 logarithmic axis, so quiet and busy days both stay readable. Zeros are replaced with a small value.' },
    { term: 'Filter extreme outliers', text: 'For volume: leaves out days more than 10 times the 95th percentile.' },
  ],
};

const utxos: HelpTopic = {
  title: 'Wallet UTXO inventory',
  body: [
    'A UTXO is an unspent Bitcoin output: the coins the federation\'s wallet holds on-chain. The observer rebuilds the list from the federation\'s history and compares it, output by output, with what the guardians\' own wallets list.',
    'Results may change while the observer\'s history is catching up.',
  ],
  terms: [
    { term: 'Guardians', text: 'One dot per compared guardian: green when it lists the output as spendable, amber when it lists it in another state, hollow when it does not list it.' },
    { term: 'Verified', text: 'Enough guardians list the output as spendable, and it matches the observer\'s history.', swatch: 'ok' },
    { term: 'Pending', text: 'Not settled yet: part of a withdrawal or its change that is still being signed or confirmed, or the observer and the guardians have not caught up with each other. The row says which.', swatch: 'minor' },
    { term: 'Mismatch', text: 'The guardians, the observer\'s history or the Bitcoin chain disagree about the output; the row says how.', swatch: 'down' },
  ],
};

const wallet: HelpTopic = {
  title: 'Federation wallet',
  body: [
    'Wallet v2 holds the federation\'s funds in a single UTXO: deposits merge into it and withdrawals peel from it.',
    'The balance is what the guardians last reported. History is also reported by the guardians, and recent operations may still be pending on Bitcoin.',
  ],
  terms: [
    { term: 'Operations on this page', text: 'How many on-chain operations the current page of history lists.' },
    { term: 'Latest operation block', text: 'The Bitcoin block height at which the newest operation was created.' },
  ],
};

const balanceHistory: HelpTopic = {
  title: 'Balance history',
  body: ['The wallet balance after each operation on this page, oldest on the left.'],
  terms: [
    { term: 'Deposit merged', text: 'A deposit was added to the wallet\'s UTXO.', swatch: 'ok' },
    { term: 'Withdrawal peeled', text: 'A withdrawal was paid out of it.', swatch: 'major' },
  ],
};

const operations: HelpTopic = {
  title: 'Recent on-chain operations',
  body: [
    'The Bitcoin transactions that changed the wallet, newest first. Each shows the net change in the wallet balance, including the on-chain fee.',
    'Select an operation for its transaction ID, fee and size.',
  ],
};

const config: HelpTopic = {
  title: 'Client config',
  body: [
    'The configuration this federation gives its clients, as JSON: the guardians\' endpoints and public keys, and each module with its settings.',
    'A wallet downloads it when joining. The other tabs are read from it and from the observer\'s polls.',
  ],
};

export const FEDERATION_HELP = {
  status, infrastructure, reachable, threshold, manifold, lastAnswer, attention, availability, modules, confirmations, invite,
  reachability, offlinePeriods, latency, activityTotal, activityChart, utxos, wallet, balanceHistory, operations, config,
};
