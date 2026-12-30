'use strict';
'require form';
'require network';

// Network > Interfaces: "ETPH phone uplink" protocol (netifd proto etph,
// /lib/netifd/proto/etph.sh). The router's internet comes from a phone
// running the Errant Solutions ETPH app, over USB or Wi-Fi (encrypted).
// Not offered here: Bluetooth (routers rarely have the Bluetooth software it needs).
network.registerPatternVirtual(/^etph-.+$/);

return network.registerProtocol('etph', {
	getI18n: function() {
		return _('ETPH phone uplink');
	},

	getIfname: function() {
		return this._ubus('l3_device') || 'etph-%s'.format(this.sid).substring(0, 15);
	},

	getOpkgPackage: function() {
		return 'etph';
	},

	isFloating: function() {
		return true;
	},

	isVirtual: function() {
		return true;
	},

	getDevices: function() {
		return null;
	},

	containsDevice: function(ifname) {
		return (network.getIfnameOf(ifname) == this.getIfname());
	},

	renderFormOptions: function(s) {
		var o;

		o = s.taboption('general', form.ListValue, 'transport', _('Connection to the phone'),
			_('USB: plug the phone into the router and tap OK when the phone asks "Open ETPH ...?" (no USB debugging needed). Wi-Fi: start ETPH in WiFi mode and copy its address and token. Bluetooth is not offered on routers (OpenWrt rarely has the Bluetooth software it needs).'));
		o.value('usb', _('USB cable'));
		o.value('wifi', _('Wi-Fi (encrypted, pairing token)'));
		o.value('auto', _('USB when plugged in, else Wi-Fi'));
		o.default = 'usb';

		o = s.taboption('general', form.Value, 'host', _('Phone address'),
			_('Shown in the ETPH app in WiFi mode, e.g. 192.168.8.153'));
		o.depends('transport', 'wifi');
		o.depends('transport', 'auto');
		o.datatype = 'host';

		o = s.taboption('general', form.Value, 'token', _('Pairing token'),
			_('The token the ETPH app shows in WiFi mode'));
		o.depends('transport', 'wifi');
		o.depends('transport', 'auto');
		o.password = true;

		o = s.taboption('general', form.Value, 'serial', _('Phone serial'),
			_('Only needed when several phones are plugged in (see Network > Phone uplink)'));
		o.depends('transport', 'usb');
		o.depends('transport', 'auto');
		o.optional = true;

		o = s.taboption('advanced', form.ListValue, 'usb_link', _('USB link'),
			_('Automatic: the accessory link (works without Developer options), or USB debugging (adb) when the phone only offers that.'));
		o.value('auto', _('Automatic'));
		o.value('aoa', _('Accessory link only (no USB debugging)'));
		o.value('adb', _('USB debugging (adb) only'));
		o.default = 'auto';
		o.optional = true;
		o.depends('transport', 'usb');
		o.depends('transport', 'auto');

		o = s.taboption('advanced', form.Flag, 'tls', _('Encrypt (TLS 1.3)'),
			_('Applies to the Wi-Fi connection (also when USB is tried first). Turn off only if the app\'s "Require encryption" switch is off.'));
		o.depends('transport', 'wifi');
		o.depends('transport', 'auto');
		o.default = o.enabled;

		o = s.taboption('advanced', form.Value, 'port', _('Port'));
		o.datatype = 'port';
		o.placeholder = '8888';
		o.optional = true;

		o = s.taboption('advanced', form.Value, 'ipaddr', _('Tunnel address'),
			_('This end of the link to the phone; pick a subnet your LAN does not use'));
		o.datatype = 'cidr4';
		o.placeholder = '10.0.0.1/24';

		o = s.taboption('advanced', form.Value, 'peeraddr', _('Phone end of the tunnel'),
			_('The phone\'s address inside the tunnel. Empty: the next address after the tunnel address above.'));
		o.datatype = 'ip4addr';
		o.optional = true;

		o = s.taboption('advanced', form.Flag, 'defaultroute', _('Use default gateway'),
			_('If unchecked, no default route is configured'));
		o.default = o.enabled;

		o = s.taboption('advanced', form.Value, 'metric', _('Use gateway metric'),
			_('Route priority: the lowest number is used first. Empty means 0. Give a backup phone uplink a higher number than your main internet connection.'));
		o.datatype = 'uinteger';
		o.placeholder = '0';

		o = s.taboption('advanced', form.Flag, 'peerdns', _('Use DNS server from the phone'),
			_('The name server the phone announces. Custom servers below are added to it; turn this off to use only the custom ones.'));
		o.default = o.enabled;

		o = s.taboption('advanced', form.DynamicList, 'dns', _('Use custom DNS servers'),
			_('Always used when set, whether or not the phone\'s DNS server is also used.'));
		o.datatype = 'ipaddr';

		o = s.taboption('advanced', form.ListValue, 'loglevel', _('Log detail'),
			_('How much the client writes to the system log (Status > System Log; search for "etph").'));
		o.value('error', _('Errors only'));
		o.value('warn', _('Warnings'));
		o.value('info', _('Normal'));
		o.value('debug', _('Detailed (for troubleshooting)'));
		o.default = 'info';
		o.optional = true;
	}
});
