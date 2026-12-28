---
id: intel-wifi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/intel-wifi
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# intel-wifi

## Qué hace y qué promete
Lo común de los wifi Intel, sin saber qué se habla con el firmware: identificar
el chip y su radio, darle energía y quitársela, cargar el firmware, colas de
envío, recepción, órdenes con respuesta, interrupciones, acceso a la memoria y a
los periféricos del chip, y volcado de un fallo. Lo usan `ctl-wifi-intel` y
`ctl-wifi-intel-dvm`.
- `Ucode` lee el `.ucode` por sus TLV; un archivo cortado o con largos falsos da
  un fallo y nunca se carga a medias.
- `Transporte` cubre las dos generaciones: TFD con planificador y RBD (hasta los
  9000), y TFH con contexto de arranque, IML, IMR y PNVM (22000 en adelante).
- `velar` deja al chip en D3 con el firmware andando y la señal PCI armada;
  `dejar_vela` lo saca y dice si fue él quien despertó a la máquina.
- Una trama de más de una página sigue en hasta tres más (A-MSDU de 11454 bytes).
- Toda espera tiene plazo. Un chip que responde todo unos queda `ausente` y no se
  vuelve a tocar.
- `tasas`: la tasa como la escribe cada versión del firmware, y la elección de
  tasa por software para los que no la hacen.

## Se toca libremente
Plazos de espera, tamaños de los anillos y los textos.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- `Trato` cambia la cola y el FIFO de las órdenes: se fija antes de cargar.
- `parar` suelta la memoria que lee el chip; se hace después de reiniciarlo,
  nunca antes.
- `esperar_uno` guarda lo demás que llega mientras espera: quien llama lo recoge
  después con `recoger`.
- La clase de memoria (`con_nic`) mantiene despierto el chip: lo que se lee fuera
  de ella puede ser basura.

## Pruebas
Sin pruebas en hardware ni compilación.

## Lo que falta
- Una sola interrupción y una sola cola de recepción por aparato.
- Volcado de la memoria entera del chip: se muestran las tablas de error y los
  registros.
- Reinicio por función o por alimentación del aparato en el bus: si `parar` y
  volver a cargar no bastan, el módulo contesta el fallo.
