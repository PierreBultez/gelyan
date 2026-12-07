import { MatDatepickerIntl } from '@angular/material/datepicker';

export class AdminDatepickerIntl extends MatDatepickerIntl {
  override calendarLabel = 'Calendrier';
  override openCalendarLabel = 'Ouvrir le calendrier';
  override closeCalendarLabel = 'Fermer le calendrier';
  override prevMonthLabel = 'Mois précédent';
  override nextMonthLabel = 'Mois suivant';
  override prevYearLabel = 'Année précédente';
  override nextYearLabel = 'Année suivante';
  override prevMultiYearLabel = 'Années précédentes';
  override nextMultiYearLabel = 'Années suivantes';
  override switchToMonthViewLabel = 'Choisir le mois et le jour';
  override switchToMultiYearViewLabel = 'Choisir l’année';
  override comparisonDateLabel = 'Date de comparaison';

  override formatYearRangeLabel(start: string, end: string): string {
    return `De ${start} à ${end}`;
  }
}
