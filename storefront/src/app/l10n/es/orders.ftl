# An order's page: its status, its lines, its parcels, the shopper's reviews
# of its products and its invoice; and the mailed review link once expired.

order_title = Pedido { $reference }
order_thanks = ¡Gracias por tu pedido!
order_recorded_before = Tu pedido
order_recorded_after = está registrado.
order_status_cancelling = Cancelación en curso.
order_status_authorized_supplier = Registrado: se hará el cargo en tu tarjeta en cuanto la tienda lo confirme.
order_status_authorized = Registrado: el pago está en curso.
order_status_paid = Pagado: la tienda lo está preparando.
order_status_fulfilled = Enviado: está en camino.
order_status_refunded = Cancelado, y el pago reembolsado.
order_status_cancelled = Cancelado. No se ha cobrado nada.
order_cancelled_notice = Tu pedido está cancelado: no se ha cobrado nada.
order_cancel = Cancelar mi pedido
order_cancel_text = Mientras la tienda no lo haya pedido a su proveedor, tu pedido se puede cancelar aquí, y no se cobra nada.
order_cancel_confirm = Confirmar la cancelación
order_tracking_number = Número de paquete:
order_parcel = Paquete { $number }
order_parcel_info_received = Anunciado al transportista
order_parcel_in_transit = En camino
order_parcel_out_for_delivery = En reparto
order_parcel_to_collect = Disponible en un punto de recogida
order_parcel_delivered = Entregado
order_parcel_failed_attempt = Intento de entrega fallido
order_parcel_exception = Incidencia en la entrega
order_parcel_expected = Llegada prevista el { $date }
order_parcel_late = Con retraso
order_parcel_progress = Paso { $stage } de { $of }
tracking_title = Seguimiento del pedido { $reference }
tracking_expected_between = Entrega prevista entre el { $first } y el { $last }
tracking_late = La entrega lleva retraso: estaba prevista como muy tarde el { $date }.
tracking_not_shipped = Tu pedido se está preparando: todavía no se ha enviado.
tracking_no_news = Tu pedido se ha enviado. Los pasos del paquete aparecerán aquí en cuanto el transportista los comunique.
tracking_cancelled = Este pedido está cancelado.
tracking_see_order = Ver todo el pedido
order_discount_before = Código promocional
order_discount_after = : -{ $amount }
order_shipping = Envío ({ $name }): { $amount }
order_shipping_free = Gratis
order_total = Total:
order_delivery_estimate = Entrega estimada: { $days } después del pedido
order_shipping_address = Dirección de entrega
order_billing_address = Dirección de facturación
order_confirmation_sent = Se envía una confirmación a { $email }.
order_reviews_title = Tus opiniones
order_review_sent = ¡Gracias! Tu opinión se ha enviado a la tienda.
order_review_revised = Tus cambios se han enviado a la tienda.
order_review_pending = Tu opinión está pendiente de que la tienda la publique.
order_review_published = Tu opinión está publicada. ¡Gracias!
order_review_rejected = La tienda no ha publicado tu opinión.
order_review_reply = Respuesta de la tienda
order_review_edit = Modificar mi opinión
order_review_rating = Tu valoración
order_review_stars =
    { $count ->
        [one] { $count } estrella
       *[other] { $count } estrellas
    }
order_review_title = Título (opcional)
order_review_body = Tu opinión
order_review_kept_photos = Tus fotos
order_review_photo_alt = Una foto que has añadido
order_review_keep_photo = Conservar esta foto
order_review_add_photos = Añadir fotos (hasta { $max } en total)
order_review_save = Guardar mis cambios
order_review_photos = Fotos (opcional, hasta { $max })
order_review_send = Enviar mi opinión
order_invoice_title = Factura
order_invoice_pending = Tu factura se está preparando: aparecerá aquí en un momento.
order_document_credit_note = Factura rectificativa { $label }
order_document_invoice = Factura { $label }
order_review_link_expired_title = Enlace caducado
order_review_link_expired_heading = Este enlace ha caducado
order_review_link_expired_text = El enlace para opinar sobre tu pedido ya no funciona. Inicia sesión con la dirección de correo electrónico con la que hiciste el pedido para encontrar tus pedidos y dar tu opinión.
