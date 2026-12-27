---
id: sdmmc
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/sdmmc
depende_de: [controlador]
decisiones: [D-011, D-017, D-029, D-035]
errores: []
zonas_protegidas: []
---

# sdmmc

## Qué hace y qué promete
El protocolo de las tarjetas, sobre el rasgo `Anfitrion`, y el controlador de la
familia `almacenamiento` (`Tarjetas`) sobre una o varias ranuras.

- SD de SDSC a SDUC, con UHS-I; SD Express se cede a PCIe si la ranura puede.
- eMMC 4.x y 5.x: HS200, HS400 con y sin estrobo, cola de órdenes (CQHCI),
  particiones de arranque, propósito general y RPMB, caché, descarte, saneado,
  BKOPS, sueño y aviso de apagado.
- SDIO: cada función se publica como aparato (`Ofrecido::Sdio`), con
  interrupciones. Un controlador puede pedir otra función de la misma tarjeta
  (`AparatoSdio::hermana`), para los chips que reparten su trabajo en varias;
  quien publica la función anota su número en la identidad
  (`Identidad::en_funcion`).
- Inserción y retiro, seguro contra escritura, reintentos; tras errores de señal
  seguidos se baja la velocidad. Al volver del sueño se comprueba que sea la
  misma tarjeta.

Módulos que lo usan: implementan `Anfitrion` y llaman a `Tarjetas::nuevo`.

## Se toca libremente
Plazos, número de reintentos y relojes de identificación.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
- El cambio a 1,8 V: si falla a medias, la tarjeta solo se recupera quitándole la
  alimentación.
- Las órdenes de RPMB y saneado no se deshacen.
- Todo lo que dice la tarjeta (CSD, EXT_CSD, CIS) llega sin garantías.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con una tarjeta.

## Lo que falta
- UHS-II no se negocia: la tarjeta trabaja como UHS-I.
- No se sube la clase de potencia de la eMMC (POWER_CLASS) ni se usa HPI.
- Las tarjetas combinadas (memoria y SDIO) se atienden solo como SDIO.
- De las órdenes crudas solo SANITIZE (borrar bloques) y SECURITY PROTOCOL a la
  RPMB; lo demás contesta «no está soportado».
- Contraseña de tarjeta (CMD42): no se maneja.
- Falta que el servicio de discos publique las funciones SDIO que llegan en las
  novedades; hoy no las usa.
