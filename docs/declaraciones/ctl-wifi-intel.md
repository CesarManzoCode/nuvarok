---
id: ctl-wifi-intel
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/intel
depende_de: [controlador, biblioteca, intel-wifi, wifi]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-314, E-375, E-421]
zonas_protegidas: []
---

# ctl-wifi-intel

## Qué hace y qué promete
Los wifi Intel de la serie 7000 en adelante, en ranura o repartidos con el
chipset: 3160, 7260, 7265, 3165, 3168, 4165, 8260, 8265, 9260, 9560, AX200,
AX201, AX210, AX211, AX411, BE200, BE201, BE202 y BE211. Usa el firmware más
nuevo de `iwlwifi-*.ucode` que sepa manejar.

Busca (también en 6 GHz), conecta, pasa datos con agregación, cifra en el chip,
ahorra energía entre balizas, hace de punto de acceso junto a la conexión en el
mismo canal, y de monitor. En wifi 7 lleva una conexión de dos enlaces (EMLSR).
Sigue la región que fija el firmware (LAR). Si el firmware se cae, muestra lo que
dejó dicho, lo vuelve a cargar y avisa `Rearrancado` para que el servicio ponga
todo de nuevo; más de cuatro caídas en un minuto esperan 30 s. Con mucho calor se
apaga 5 s. Al suspender apaga el chip; al despertar carga el firmware otra vez.

Recibe del servicio el aparato de ACPI y las variables UEFI (`pci-con-firmware`) y
cumple los límites de potencia del fabricante. Si están y no se entienden, lo dice y
usa lo más bajo: SAR de 0 dBm, 150 mW de gasto y SRD apagado. En 6 GHz se queda bajo
la potencia que anuncia el punto. Si se le pide, sigue unido con el equipo dormido y
lo despierta (`vela.rs`).

De 22000 en adelante las tasas, los números de secuencia y la agregación los
lleva el firmware. En 7000 a 9000 los lleva el módulo (`viejo/`).

## Se toca libremente
Capacidades declaradas, plazos, textos, y los tiempos de búsqueda.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- La forma de cada orden depende de la versión que el firmware anuncia (`v`).
  Si anuncia la capacidad 110 sin decir la versión de una orden de enlace o de
  estación, es la 1.
- `enlaces.rs`: el orden es canal, MAC, enlace y estación; deshacer va al revés.
- `recepcion.rs`: los 9000 entregan al revés las direcciones de cada parte de un
  A-MSDU, y el relleno va detrás del IV solo si el chip descifró.
- `viejo/estaciones.rs`: si la secuencia salta con la cola vacía, la cola de
  agregación se configura otra vez.
- `antenas.rs`, `amsdu.rs`: lo que dice el firmware cambia con la tasa; al rehacer una
  estación se parte de «no juntar».
- `vela.rs`: después de `D3_CONFIG` el firmware no toma órdenes, y la memoria del chip
  no se suelta hasta que la máquina vuelve.
- Un campo en cero no siempre quiere decir «nada»: véase E-375.

## Pruebas
Sin pruebas en hardware ni compilación.

## Lo que falta
- **Límites del equipo**: EWRD se lee pero siempre rige el perfil 1, porque el equipo no
  dice por ninguna vía conocida cuándo tocan los demás (I-093). ECKV, DSBR, PDGC,
  STEP y WRDD no se usan, ni la función 11 (RFI) de `_DSM`.
- **6 GHz**: un perfil de un punto con varias redes (multi-BSSID) se rige por la
  potencia del que lo anuncia.
- **Radar como punto de acceso**: el firmware no vigila radares (I-093); en esos
  canales no se ofrece una red y el servicio dice por qué.
- **TWT**: `twt` contesta que no está soportado (I-093).
- **Despertar al equipo**: no en los firmware sin imagen única (parte de los 7000 y
  8000), con TKIP o WEP, ni siendo también punto o monitor: contesta que no está soportado y se apaga como siempre. No contesta por
  IPv6. Dice si despertó al equipo, no con qué trama. Arma el `_PRW` de su propio
  aparato; el del puente del que cuelga lo arma el núcleo ([aparatos](aparatos.md)).
- **A-MSDU al enviar**: no antes de los 9000, a propósito.
- **Clientes del punto que duermen**: el fin de un periodo de U-APSD con tramas va en la
  última y se sabe por su envío o por `EOSP_NOTIFICATION` (o a los 500 ms); mientras, otra
  petición no cuenta, y lo que quedó de uno cortado sale en el siguiente. Si una estación HE
  (22000 a AX210) pide y no hay nada guardado, no se le contesta: ese firmware no toma nulas
  para ella.
- Quedarse en un canal ajeno, y reservar el canal si no es para conectarse:
  `proteger` contesta que no está soportado.
- 80+80 MHz, partir tramas y WEP por el chip: contesta que no está soportado; el
  WEP lo cifra el servicio. TKIP solo como estación, y en 7000 a 9000 también lo
  hace el servicio.
- Punto de acceso con gestión protegida de grupo (BIP) solo si el firmware lo
  dice; en 7000 a 9000 la cifra el servicio.
- En 7000 a 9000, con calor solo se frena el envío.
- Puntos de acceso de más de un enlace.
