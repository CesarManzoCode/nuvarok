---
id: ctl-periferico-fido
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/fido
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314, E-393]
zonas_protegidas: []
---

# ctl-periferico-fido

## Qué hace y qué promete

Llaves FIDO: CTAPHID sobre los reportes HID (canal, mensajes repartidos, KEEPALIVE, CANCEL,
errores). Lo que va dentro lo arma [fido2](fido2.md) en el programa.
- Toma cualquier llave, sea de quien sea: `usb` lee el descriptor de reporte de cada interfaz
  HID y anota en su identidad la página de uso común; la regla `Regla::usb_hid_fido()` elige la
  página `F1D0` (el mismo mecanismo que el concentrador de sensores). Al arrancar se exige además
  el uso `F1D0:0001`.
- Cada KEEPALIVE se avisa a quien lo pida; una transacción a la vez; `cancelar` desde
  cualquier hilo.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Los mensajes y los plazos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Lo que se copia de un cerrojo para pasarlo a quien lo vuelve a tomar va en su propio `let` (E-393).
- La elección por uso depende de que `usb` pueda leer el descriptor de reporte al publicar; si
  no puede, lo dice y la llave queda para `hid-usb`.
- Necesita que `usb` deje libres las HID que no son teclado ni ratón de arranque.

### Lo que falta
- Nada se compiló ni se probó.
- Una llave cuya interfaz HID mezcle colecciones de otras páginas (no se conoce ninguna).
- CTAPHID por NFC o Bluetooth.

## Pruebas
Ninguna propia.
