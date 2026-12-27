import { CAP, PLAID } from './catalog';
import { adminApi } from './env';

/** The demo shop holds 12 units of each product: too few for the orders of the whole suite. */
export default async function restock(): Promise<void> {
  const api = await adminApi();
  try {
    for (const { sku } of [PLAID, CAP]) {
      const { items } = await (await api.get(`/api/admin/v1/products?q=${sku}`)).json();
      const { id } = items.find((product: { sku: string }) => product.sku === sku);
      const response = await api.patch(`/api/admin/v1/products/${id}`, { data: { inventory: { quantity: '500' } } });
      if (!response.ok()) throw new Error(`restock ${sku}: ${await response.text()}`);
    }
  } finally {
    await api.dispose();
  }
}
