export {
  ADMIN_NAV_ROUTES,
  ADMIN_WIDGETS,
  DEFAULT_ADMIN_NAV_GROUP,
  ORDER_DETAIL_TABS,
  PRODUCT_DETAIL_TABS,
  TABLE_EXTRA_COLUMNS,
  type AdminDetailTabExtension,
  type AdminExtensibleTableId,
  type AdminNavGroup,
  type AdminNavRouteExtension,
  type AdminTableColumnExtension,
  type AdminWidgetExtension,
} from './tokens';

export {
  type AdminExtensionConfig,
  flattenAdminExtensions,
  provideAdminExtension,
  provideAdminNavRoutes,
  provideAdminWidgets,
  provideOrderDetailTabs,
  provideProductDetailTabs,
  provideTableExtraColumns,
} from './providers';
