import { DOCS, termOf, type HelpTopic } from './topic.ts';

const gateways: HelpTopic = {
  title: 'Lightning gateways',
  body: [
    'A gateway connects the federation to the Lightning Network: it swaps the federation\'s ecash for Lightning payments in both directions. These are the gateways registered with the federation\'s Lightning module.',
    'The observer reads the registry regularly; a gateway\'s status follows how long ago it was last seen there.',
  ],
  terms: [
    { term: 'Online', text: 'Seen within the last 15 minutes.', swatch: 'ok' },
    { term: 'Degraded', text: 'Last seen 15 to 30 minutes ago.', swatch: 'minor' },
    { term: 'Offline', text: 'Not seen for more than 30 minutes.', swatch: 'down' },
    { term: 'Unknown', text: 'Never seen by the observer.', swatch: 'neutral' },
    { term: 'Retired', text: 'Not seen for more than 7 days; kept under the Retired filter.' },
    { term: 'Vetted', text: 'Marked as vetted by the federation in its registry.' },
  ],
  link: DOCS.federations,
};

const uptime: HelpTopic = {
  title: 'Uptime and observed',
  body: [
    'Uptime is the share of the observed time in which the gateways were seen in the registry, averaged over the gateways with at least one poll in the selected window.',
    'Observed is the share of the window the observer has polls for, averaged over all gateways, including those without a poll. The rest is unknown and is left out of uptime.',
    'Retired gateways are in neither figure.',
  ],
};

const trend: HelpTopic = {
  title: 'Gateway availability trend',
  body: [
    'Each point combines the gateway polls recorded on that day: the share in which the polled gateways were seen. Days are in UTC.',
    'Polls made more than 7 days after a gateway was last seen are left out, so a retired gateway stops lowering the trend.',
  ],
};

const gateway: HelpTopic = {
  title: 'Gateway',
  body: ['The name the gateway\'s Lightning node advertises, its gateway ID and its Lightning node public key. Two gateways can share a name; the keys tell them apart.'],
};

const availability: HelpTopic = {
  title: 'Availability',
  body: [
    'The gateway\'s status now and when it was last seen, then its uptime over the selected window with the share of the window the observer has polls for.',
    'The strip splits the window into 30 parts, oldest on the left.',
    'Uptime and the observed share count recorded polls only. "On", "Off" and "Unknown" are estimated durations: while a gateway is offline, the time since it was last seen counts as "Off" even where no poll was recorded.',
  ],
  terms: [
    { term: 'Online', text: 'Seen in every poll of that part.', swatch: 'ok' },
    { term: 'Degraded', text: 'Seen in some polls.', swatch: 'minor' },
    { term: 'Offline', text: 'Seen in none.', swatch: 'down' },
    { term: 'Unknown', text: 'No polls recorded.', swatch: 'neutral' },
  ],
};

const activity: HelpTopic = {
  title: 'Activity',
  body: [
    'Lightning contracts the federation recorded for this gateway in the window: funds are payments started, settles are payments completed and cancels are payments given up, with the value they moved.',
    'The score ranks gateways by use: funds + 3 × settles − 1.5 × cancels, plus a small bonus for volume.',
  ],
};

const trust: HelpTopic = {
  title: 'Trust',
  body: ['Vetted gateways are marked by the federation itself in its registry. "Not vetted" is the default and says nothing bad about a gateway.'],
};

const directory: HelpTopic = {
  title: 'Reading a gateway',
  body: ['One row per gateway registered with the federation. Select one for its keys, endpoint, history and raw announcement.'],
  terms: [termOf(gateway), termOf(availability), termOf(activity), termOf(trust)],
};

const identity: HelpTopic = {
  title: 'Identity',
  body: ['Who the gateway is, as it registered itself with the federation.'],
  terms: [
    { term: 'Gateway ID', text: 'The public key that identifies the gateway.' },
    { term: 'Lightning node', text: 'The public key of the Lightning node behind it.' },
    { term: 'API endpoint', text: 'The address wallets reach the gateway at.' },
    termOf(trust, 'Vetted'),
  ],
};

const rawAnnouncement: HelpTopic = {
  title: 'Raw announcement',
  body: ['The gateway\'s registration exactly as the federation published it, for checking the figures above against the source.'],
};

const registered: HelpTopic = {
  title: 'Registered gateways',
  body: ['Gateways currently registered with this federation\'s Lightning v2 module. Gateways that left the registry are under the Removed filter.'],
};

const onlineNow: HelpTopic = {
  title: 'Online now',
  body: ['Gateways that answered the observer\'s latest check and said they support this federation.'],
  terms: [
    { term: 'Online', text: 'Answered a routing-info check and supports this federation.', swatch: 'ok' },
    { term: 'Degraded', text: 'Answered, but did not confirm support for this federation.', swatch: 'minor' },
    { term: 'Offline', text: 'Did not answer the latest check.', swatch: 'down' },
    { term: 'Unknown', text: 'Not checked in the last 15 minutes, or the observer could not run the check.', swatch: 'neutral' },
  ],
};

const CHECK_OUTCOME = 'A check asks the gateway for its routing information for this federation. It succeeds only when the gateway answers and confirms that it supports the federation.';

const probeSuccess: HelpTopic = {
  title: 'Probe success',
  body: [
    'Share of the observer\'s checks of these gateways that succeeded in the selected window.',
    CHECK_OUTCOME,
    'Time without a check is left out; it does not count as a failure.',
  ],
};

const medianResponse: HelpTopic = {
  title: 'Median response',
  body: ['The middle value of the response times of the gateways that are Online now, each from its latest check and measured from the observer. Gateways in any other state are left out.'],
};

const trendV2: HelpTopic = {
  title: 'Gateway availability trend',
  body: [
    'Share of checks that succeeded in each period, across every gateway of this Lightning module. Times are in UTC.',
    CHECK_OUTCOME,
    'A gap means the observer made no check in that period, which is not a failure.',
  ],
};

const registry: HelpTopic = {
  title: 'Registry',
  body: [
    'The list of gateways is read from the guardians. This line says how many of them answered the observer\'s latest read and when.',
    'While only some guardians answer, earlier registrations are kept, so a gateway is not dropped because one guardian was unreachable.',
  ],
};

const fees: HelpTopic = {
  title: 'Routing fees',
  body: ['What the gateway charges per payment: a fixed amount in sats plus a share of the amount in parts per million (ppm). 5,000 ppm is 0.5%.'],
};

const contracts: HelpTopic = {
  title: 'Contract activity',
  body: [
    'Lightning contracts the federation recorded for this gateway in the window. Incoming contracts receive a payment into the federation; outgoing ones pay out and end claimed (paid), refunded or cancelled.',
    'Counts show federation activity, not routing capacity. Activity is matched by the module key the gateway reports about itself, which the observer cannot verify. A key that another registered gateway also reports is credited to neither.',
  ],
};

const availabilityV2: HelpTopic = {
  title: 'Availability',
  body: [
    'The gateway\'s status and response time in the latest check, then the share of checks that succeeded in the window. The strip shows the window oldest to newest: green when every check in a part succeeded, amber when some did, red when none did and grey when no check was made.',
    CHECK_OUTCOME,
  ],
};

const directoryV2: HelpTopic = {
  title: 'Reading a gateway',
  body: ['One row per gateway. Select one for its keys, fees and activity.'],
  terms: [termOf(availabilityV2), termOf(fees), termOf(contracts)],
};

const identityV2: HelpTopic = {
  title: 'Identity',
  body: ['Who the gateway is, from the federation\'s registry and the gateway\'s own answers.'],
  terms: [
    { term: 'API endpoint', text: 'The address wallets reach the gateway at; it is also how the registry names it.' },
    { term: 'Lightning node', text: 'The public key of the Lightning node behind it.' },
    { term: 'Federation module key', text: 'The key the gateway says its contracts in this federation are made with. It is used to match activity to the gateway; the observer cannot verify it.' },
    { term: 'Reported by guardians', text: 'The guardians whose registry lists the gateway.' },
  ],
};

export const GATEWAY_HELP = { gateways, uptime, trend, gateway, availability, activity, trust, directory, identity, rawAnnouncement };
export const GATEWAY_V2_HELP = {
  registered, onlineNow, probeSuccess, medianResponse, trend: trendV2, registry, fees, contracts,
  availability: availabilityV2, directory: directoryV2, identity: identityV2,
};
