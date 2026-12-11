module.exports = function assert(ok, message) {
  if (!ok) {
    throw new Error(message);
  }
};
