--  The ADS-B payloads of the stream (SPEC DIS-2): the checks of a payload and the reading of one
--  record into a report. Written from docs/ADSB_PAYLOAD.md.
--

with Dis_Types;  use Dis_Types;
with Dis_Report; use Dis_Report;

--  REQ: OA-DIS-030
--  REQ: OA-DIS-025
package Dis_Ads
  with SPARK_Mode
is
   type Payload_Class is
     (Not_Ads,      --  another payload: counted and ignored
      Bad_Length,   --  an ADS magic but not the length its own header gives: not a frame
      Refused,      --  a nonzero reserved field or too many records: refused whole
      Good);

   subtype Version_T is Natural range 1 .. 3;

   --  Classifies the payload at Data (First .. First + Len - 1). For Good, Version, the record
   --  length and the number of records are given.
   procedure Classify
     (Data    : Byte_Array;
      First   : Natural;
      Len     : Natural;
      Class   : out Payload_Class;
      Version : out Version_T;
      Rec_Len : out Natural;
      Count   : out Natural)
   with Pre  => Data'Last < 2**30 and then First >= Data'First and then First <= Data'Last + 1
                and then Len <= Data'Last + 1 - First,
        Post => (if Class = Good then
                   Rec_Len in 64 | 80 and then Len = 16 + Rec_Len * Count
                   and then Count <= 60_000);

   --  Reads record N of a good payload. False when the record is dropped (a latitude or
   --  longitude out of range, or flags in bits 5 to 7).
   procedure Read_Record
     (Data    : Byte_Array;
      First   : Natural;
      Rec_Len : Natural;
      N       : Natural;
      Count   : Natural;
      R       : out Report;
      Ok      : out Boolean)
   with Pre => Rec_Len in 64 | 80 and then Count <= 60_000 and then N < Count
               and then Data'Last < 2**30 and then First >= Data'First
               and then First <= Data'Last + 1
               and then First + 16 + Rec_Len * Count <= Data'Last + 1;

end Dis_Ads;
