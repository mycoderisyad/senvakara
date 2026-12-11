import assert from "tiny-assert";

// Line and cart totals for the checkout page.
export function lineTotal(item) {
  assert(item.quantity >= 0, "quantity below zero: " + item.sku);
  return item.price * item.quantity;
}

export function cartTotal(items) {
  let sum = 0;
  for (const item of items) {
    sum += lineTotal(item);
  }
  return sum;
}
