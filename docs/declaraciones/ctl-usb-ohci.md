---
id: ctl-usb-ohci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/usb/ohci
depende_de: [controlador, usb-anfitrion]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-usb-ohci

## Qué hace y qué promete
Anfitriones OHCI 1.0a (PCI 0C0310). Fuentes en I-069.

- Toma el controlador del firmware (`OwnershipChangeRequest`).
- Control, bulk, interrupción e isócronas; 90 % de cada trama para lo periódico.
- Termina las transferencias por `HeadP` del ED: la cola de hechos no se recorre (solo se borra WDH).
- Un punto se detiene con `sKip` y una trama de espera.
- Error irrecuperable: `Suceso::Muerto`; `recuperar` lo reprograma (cubre las interrupciones perdidas
  de NEC).
- Rarezas: AMD-756 (lecturas corrompidas, sin suspensión, corriente fija), Compaq ZFMicro (pausas),
  SiS/OPTi (pierden `HcControl` al reiniciarse), ALi de ciertos Toshiba e ITE 8152 (sin suspensión).

## Se toca libremente
Mensajes, tamaños máximos, plazos.

## No tocar sin revisar
`examinar_cola`: con un paquete corto antes del último TD el ED queda detenido y se adelanta `HeadP`.

## Dónde tener más cuidado
El toggle: un TD a medias lo guarda él, no el ED (`parar_punto`).

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- AMD SB800 (arreglo de la precarga), AMD SB700 (suspensión global), PLL de AMD, NSC SuperIO (se
  identifica por otra función PCI), OPTi (listas de control y bulk): no se aplican.
- Loongson LS7A con registros desplazados: `iniciar` falla en `HcRevision`.
- No avisa el desbordamiento del horario.
- El controlador no se suspende solo cuando está ocioso.
