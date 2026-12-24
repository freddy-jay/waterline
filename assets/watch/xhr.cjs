// The requests a page sends by `XMLHttpRequest`: axios and others that do not use `fetch`.
'use strict';

module.exports = ({ begin, end }) => {
  const { prototype } = XMLHttpRequest;
  const { open, setRequestHeader, send } = prototype;
  const asked = new WeakMap();
  prototype.open = function (method, address, ...rest) {
    asked.set(this, { method: String(method), address: String(address), headers: new Headers() });
    return Reflect.apply(open, this, [method, address, ...rest]);
  };
  prototype.setRequestHeader = function (name, value) {
    try {
      asked.get(this)?.headers.append(name, value);
    } catch {}
    return Reflect.apply(setRequestHeader, this, [name, value]);
  };
  prototype.send = function (body) {
    try {
      const { method, address, headers } = asked.get(this);
      const event = begin(method, address, (h) => headers.get(h), body);
      this.addEventListener('loadend', () => end(event, this.status || undefined), { once: true });
    } catch {}
    return Reflect.apply(send, this, [body]);
  };
};
