-- Share receipt dates between the queue filter and the case review.
CREATE VIEW withdrawal_order_timing_facts WITH (security_invoker = true) AS
SELECT o.id AS order_id, o.created_at AS placed, le.timezone,
       CASE
         WHEN lines.physical_count = 0 THEN o.created_at
         WHEN lines.all_delivered THEN shipments.last_delivery
       END AS period_start,
       lines.physical_count > 0 AS physical,
       COALESCE(jsonb_typeof(o.contract_snapshot -> 'contract_documents' -> 'withdrawal_form') = 'object'
           AND jsonb_typeof(o.contract_snapshot -> 'contract_documents' -> 'terms') = 'object', false) AS informed,
       exclusions.excluded_count, exclusions.known_count
FROM orders o
JOIN legal_entities le ON le.id = o.legal_entity_id
CROSS JOIN LATERAL (
    SELECT COUNT(*) AS physical_count, bool_and(
        oi.qty_ordered - oi.qty_canceled <= COALESCE((
            SELECT SUM(si.qty) FROM shipment_items si JOIN shipments s ON s.id = si.shipment_id
            WHERE si.order_item_id = oi.id AND s.status IN ('delivered', 'returned')
              AND s.delivered_at IS NOT NULL
        ), 0)
    ) AS all_delivered
    FROM order_items oi
    WHERE oi.order_id = o.id AND oi.product_type NOT IN ('virtual', 'downloadable')
) lines
CROSS JOIN LATERAL (
    SELECT MAX(s.delivered_at) AS last_delivery FROM shipments s
    WHERE s.order_id = o.id AND s.status IN ('delivered', 'returned')
) shipments
CROSS JOIN LATERAL (
    SELECT COUNT(*) FILTER (WHERE item ->> 'is_withdrawal_excluded' = 'true') AS excluded_count,
           COUNT(*) FILTER (WHERE jsonb_typeof(item -> 'is_withdrawal_excluded') = 'boolean') AS known_count
    FROM jsonb_array_elements(COALESCE(o.contract_snapshot -> 'items', '[]')) item
) exclusions;

-- A selected delivery charge can include a premium. Surface outstanding charges
-- for merchant review without treating the whole charge as the statutory minimum.
CREATE VIEW withdrawal_delivery_refund_review WITH (security_invoker = true) AS
SELECT r.withdrawal_id
FROM withdrawal_reviews r JOIN orders o ON o.id = r.order_id
WHERE r.status IN ('approved', 'completed')
  AND o.total_paid > 0
  AND o.shipping_incl_tax > COALESCE((
      SELECT SUM(cm.shipping_excl_tax + cm.shipping_tax_amount)
      FROM credit_memos cm JOIN payment_refunds pr ON pr.credit_memo_id = cm.id
      WHERE cm.order_id = o.id AND pr.status = 'succeeded'
  ), 0)
  AND NOT EXISTS (
      SELECT 1 FROM order_items oi
      LEFT JOIN withdrawal_line_decisions d
        ON d.order_item_id = oi.id AND d.withdrawal_id = r.withdrawal_id
      WHERE oi.order_id = o.id AND COALESCE(d.accepted_qty, 0) < oi.qty_ordered - oi.qty_canceled
  );

GRANT SELECT ON withdrawal_order_timing_facts, withdrawal_delivery_refund_review TO gelyan_app;
