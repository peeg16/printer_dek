import { describe, expect, it } from 'vitest';
import { parseRangeText, rangeProblem } from './searchPrefs';

describe('rangeProblem', () => {
	it('accepts the forms the scanner takes', () => {
		for (const ok of [
			'192.168.1.0/24',
			'10.0.4.0/22',
			'10.0.0.10-10.0.0.50',
			'10.0.0.10-50',
			'172.16.5.9',
			'169.254.38.252',
		]) {
			expect(rangeProblem(ok), ok).toBeNull();
		}
	});

	it('explains what is wrong', () => {
		expect(rangeProblem('10.0.0.0/16')).toBe('size');
		expect(rangeProblem('10.0.0.0-10.0.8.0')).toBe('size');
		expect(rangeProblem('8.8.8.0/24')).toBe('public');
		expect(rangeProblem('printer.local')).toBe('format');
		expect(rangeProblem('10.0.0.50-10')).toBe('format');
		expect(rangeProblem('300.1.1.1')).toBe('format');
	});
});

describe('parseRangeText', () => {
	it('splits on lines and commas and drops blanks', () => {
		expect(parseRangeText('192.168.1.0/24\n\n 10.0.0.5 , 10.0.0.6\n')).toEqual([
			'192.168.1.0/24',
			'10.0.0.5',
			'10.0.0.6',
		]);
	});
});
