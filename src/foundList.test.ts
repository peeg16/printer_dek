import { describe, expect, it } from 'vitest';
import { Discovered } from './api';
import { mergeFound } from './foundList';

const dev = (host: string, name: string, extra: Partial<Discovered> = {}): Discovered => ({
	host,
	name,
	addresses: [],
	scanner: false,
	printer: true,
	esclRoot: null,
	ippResource: null,
	...extra,
});

describe('mergeFound', () => {
	// What the HP M126nw left behind: a bare-IP find, the installed queue, and the full find.
	const bareIp = dev('169.254.38.252', 'HP LaserJet Pro MFP M126nw', {
		addresses: ['169.254.38.252'],
		sources: ['network', 'bonjour'],
	});
	const queue = dev('localhost', 'HP LaserJet Pro MFP M126nw[DAE2C8]', {
		ippResource: 'printers/HP_LaserJet',
		sources: ['installed'],
	});
	const full = dev('DEVDAE2C8.local.', 'HP LaserJet Pro MFP M126nw[DAE2C8]', {
		addresses: ['169.254.38.252'],
		sources: ['installed', 'bonjour', 'network'],
	});

	it('folds older entries for the same printer into the fresh find', () => {
		const list = mergeFound([bareIp, queue], [full]);
		expect(list).toHaveLength(1);
		expect(list[0].host).toBe('DEVDAE2C8.local.');
		expect(new Set(list[0].sources)).toEqual(new Set(['installed', 'bonjour', 'network']));
	});

	it('keeps the network route when the installed queue is found again later', () => {
		const list = mergeFound([full], [queue]);
		expect(list).toHaveLength(1);
		expect(list[0].host).toBe('DEVDAE2C8.local.');
	});

	it('keeps different printers, even the same model, apart', () => {
		const a = dev('10.0.0.5', 'HP LaserJet Pro MFP M126nw', { addresses: ['10.0.0.5'] });
		const b = dev('10.0.0.6', 'HP LaserJet Pro MFP M126nw', { addresses: ['10.0.0.6'] });
		expect(mergeFound([a], [b])).toHaveLength(2);
	});
});

describe('mergeFound order', () => {
	it('ends with one entry whatever order the copies come in', () => {
		const bareIp = dev('169.254.38.252', 'HP LaserJet Pro MFP M126nw', {
			addresses: ['169.254.38.252'],
			sources: ['network'],
		});
		const queue = dev('localhost', 'HP LaserJet Pro MFP M126nw[DAE2C8]', {
			ippResource: 'printers/HP',
			sources: ['installed'],
		});
		const full = dev('DEVDAE2C8.local.', 'HP LaserJet Pro MFP M126nw[DAE2C8]', {
			addresses: ['169.254.38.252'],
			sources: ['bonjour'],
		});
		for (const order of [
			[bareIp, full, queue],
			[queue, bareIp, full],
			[bareIp, queue, full],
		]) {
			const list = mergeFound([], order);
			expect(list.map((d) => d.host)).toEqual(['DEVDAE2C8.local.']);
		}
	});
});
